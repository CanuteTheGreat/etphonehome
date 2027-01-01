//! Everything a front end (Linux CLI, Windows CLI, GUI) needs to turn a
//! profile or command line into a running tethering session: target
//! resolution, ADB port forwarding, TUN + route setup, auto-reconnect,
//! Bluetooth RFCOMM (Linux), mDNS discovery and the profile commands.
//!
//! This used to be copy-pasted into `linux/src/main.rs` and
//! `windows/src/main.rs` (and was missing from the GUI entirely), with no
//! tests. Keeping one implementation here means the CLI and GUI behave the
//! same and the logic is exercised by `cargo test`.

use crate::config::{Config, ConnectionType, Profile};
use crate::connection_service::{ConnectionService, ConnectionState};
use crate::filter::FilterConfig;
use crate::host::{self, HookInfo, HostIntegration};
use crate::protocol::capabilities;
use crate::session::{self, ConnectOptions, ForwardOptions, SessionEnd, Transport};
use anyhow::{bail, Context, Result};
use log::{error, info, warn};
use std::future::Future;
use std::net::SocketAddr;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Default TCP port the Android app listens on.
pub const DEFAULT_PORT: u16 = 8888;
/// Address the desktop end of the TUN link gets (Android's VPN side is .2).
pub const TUN_ADDRESS: &str = "10.0.0.1";
pub const TUN_NETMASK: &str = "255.255.255.0";
pub const TUN_PEER: &str = "10.0.0.2";
/// IPv6 ends of the tunnel link (a ULA /64). The phone core answers on
/// `fd65:7470:6800::2` (`RelayConfig.localAddress6`).
pub const TUN_ADDRESS6: &str = "fd65:7470:6800::1";
pub const TUN_PEER6: &str = "fd65:7470:6800::2";
/// mDNS service type registered by the Android app's NsdAdvertiser.
pub const MDNS_SERVICE_TYPE: &str = "_etphonehome._tcp.local.";

/// Where the session's bytes travel.
#[derive(Debug, Clone)]
pub enum Target {
    /// USB (via `adb forward`, `adb_port` set) or WiFi over TCP.
    Tcp {
        opts: ConnectOptions,
        adb_port: Option<u16>,
    },
    /// Bluetooth RFCOMM (SPP, channel 1).
    Bluetooth {
        address: String,
        token: Option<String>,
    },
    /// Router: a phone on USB (built-in ADB host) when one is plugged in,
    /// otherwise WiFi (if configured), decided again on every attempt.
    Auto {
        usb_port: u16,
        wifi: Option<ConnectOptions>,
    },
}

/// A fully-resolved description of one session.
#[derive(Debug, Clone)]
pub struct SessionPlan {
    pub target: Target,
    pub tun_name: String,
    pub filter: FilterConfig,
    /// Routes/DNS ownership, hook scripts, status file, TUN addresses.
    pub host: HostIntegration,
}

/// Resolve `host:port`, accepting IP literals and hostnames.
///
/// The old CLI did `format!("{}:{}", host, port).parse::<SocketAddr>()`,
/// which only accepts IP literals, so a profile host like `pixel.local`
/// failed with "invalid socket address syntax".
pub async fn resolve_addr(host: &str, port: u16) -> Result<SocketAddr> {
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    let mut addrs = tokio::net::lookup_host((host, port))
        .await
        .context(format!("could not resolve host '{}'", host))?;
    addrs
        .find(|a| a.is_ipv4())
        .context(format!("host '{}' has no IPv4 address", host))
}

/// Build the session plan for a saved profile: picks the right token (the
/// profile's own, else the old global `auth.wifi_token` / `auth.bluetooth_token`,
/// see `Config::token_for`), the TLS flag, the port, the connect timeout
/// (`[advanced] timeout`) and the profile's filter rules.
pub async fn plan_for_profile(
    config: &Config,
    profile: &Profile,
    tun_name: &str,
) -> Result<SessionPlan> {
    let target = match profile.connection_type {
        ConnectionType::Usb => {
            let port = profile.port.unwrap_or(DEFAULT_PORT);
            Target::Tcp {
                opts: ConnectOptions {
                    addr: SocketAddr::from(([127, 0, 0, 1], port)),
                    capabilities: capabilities::USB,
                    token: None,
                    tls: false,
                    timeout: config.connect_timeout(),
                },
                adb_port: Some(port),
            }
        }
        ConnectionType::Wifi => {
            let host = profile
                .host
                .as_deref()
                .context(format!("WiFi profile '{}' has no host", profile.name))?;
            let addr = resolve_addr(host, profile.port.unwrap_or(DEFAULT_PORT)).await?;
            Target::Tcp {
                opts: ConnectOptions {
                    addr,
                    capabilities: capabilities::WIFI,
                    token: config.token_for(profile),
                    tls: config.auth.tls_enabled,
                    timeout: config.connect_timeout(),
                },
                adb_port: None,
            }
        }
        ConnectionType::Bluetooth => Target::Bluetooth {
            address: profile.address.clone().context(format!(
                "Bluetooth profile '{}' has no address",
                profile.name
            ))?,
            token: config.token_for(profile),
        },
    };
    if let Some(problem) = profile.filter.wire_problem() {
        bail!("Profile '{}' can't be used: {}", profile.name, problem);
    }
    Ok(SessionPlan {
        target,
        tun_name: tun_name.to_string(),
        filter: profile.filter.clone(),
        host: HostIntegration::default(),
    })
}

/// `adb forward tcp:PORT tcp:PORT`: connections to this computer's
/// 127.0.0.1:PORT are carried over USB to the phone's 127.0.0.1:PORT, where
/// the app's USB-mode server listens (loopback-only on the phone).
///
/// This used to run `adb reverse`, which is the opposite direction (phone
/// port -> computer port): with the app already listening it fails with
/// "cannot bind listener: Address already in use", and if it ran first the
/// app could not bind its port. Either way USB tethering never connected.
pub fn setup_adb_forwarding(port: u16) -> Result<()> {
    setup_adb_forwarding_for(port, None)
}

/// The `adb` arguments for forwarding `port`, optionally to one phone
/// (`-s <serial>`) when several are plugged in.
pub fn adb_forward_args(port: u16, serial: Option<&str>) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(s) = serial.filter(|s| !s.trim().is_empty()) {
        args.push("-s".to_string());
        args.push(s.trim().to_string());
    }
    args.push("forward".to_string());
    args.push(format!("tcp:{}", port));
    args.push(format!("tcp:{}", port));
    args
}

/// [`setup_adb_forwarding`] for one phone (`adb -s <serial>`).
pub fn setup_adb_forwarding_for(port: u16, serial: Option<&str>) -> Result<()> {
    info!("Setting up ADB port forwarding (tcp:{})...", port);
    let output = Command::new("adb")
        .args(adb_forward_args(port, serial))
        .output()
        .context("ADB not found. Please install Android Debug Bridge (adb)")?;
    if !output.status.success() {
        bail!(
            "ADB port forwarding failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    info!(
        "ADB port forwarding set up: this computer port {0} -> phone port {0}",
        port
    );
    Ok(())
}

/// Pull the WiFi IPv4 address out of `ip addr show wlan0` output.
pub fn parse_wlan_ip(ip_addr_output: &str) -> Option<String> {
    ip_addr_output.lines().find_map(|line| {
        let line = line.trim();
        let rest = line.strip_prefix("inet ")?;
        let cidr = rest.split_whitespace().next()?;
        let ip = cidr.split('/').next()?;
        if ip.starts_with("127.") {
            None
        } else {
            Some(ip.to_string())
        }
    })
}

/// Ask the USB-connected phone for its WiFi IP via ADB.
pub fn discover_ip_via_adb() -> Result<String> {
    let output = Command::new("adb")
        .args(["shell", "ip", "addr", "show", "wlan0"])
        .output()
        .context("ADB not found. Please install Android Debug Bridge (adb)")?;
    if !output.status.success() {
        bail!(
            "Failed to query the phone's WiFi interface: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    parse_wlan_ip(&String::from_utf8_lossy(&output.stdout)).context(
        "Could not find a WiFi IP address. Make sure the phone is connected via USB with USB \
         debugging enabled, and is connected to WiFi",
    )
}

/// A device found by mDNS.
#[derive(Debug, Clone)]
pub struct DiscoveredDevice {
    pub name: String,
    pub hostname: String,
    pub addresses: Vec<std::net::IpAddr>,
    pub port: u16,
}

/// Browse mDNS for the Android app's `_etphonehome._tcp` service.
pub async fn discover_mdns(timeout: Duration) -> Result<Vec<DiscoveredDevice>> {
    let mdns = mdns_sd::ServiceDaemon::new().context("Failed to create mDNS service daemon")?;
    let receiver = mdns
        .browse(MDNS_SERVICE_TYPE)
        .context("Failed to browse for services")?;
    let deadline = Instant::now() + timeout;
    let mut found: Vec<DiscoveredDevice> = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        match tokio::time::timeout(left, receiver.recv_async()).await {
            Ok(Ok(mdns_sd::ServiceEvent::ServiceResolved(info))) => {
                let mut addresses: Vec<std::net::IpAddr> =
                    info.get_addresses().iter().copied().collect();
                addresses.sort();
                let dev = DiscoveredDevice {
                    name: info.get_fullname().to_string(),
                    hostname: info.get_hostname().to_string(),
                    addresses,
                    port: info.get_port(),
                };
                if !found.iter().any(|d| d.name == dev.name) {
                    info!("Found device: {}", dev.name);
                    found.push(dev);
                }
            }
            Ok(Ok(_)) => {}
            Ok(Err(_)) | Err(_) => break,
        }
    }
    // Wait for the daemon's goodbye: dropping its reply channel makes
    // mdns-sd log a spurious "failed to send response of shutdown" error.
    if let Ok(done) = mdns.shutdown() {
        let _ = done.recv_timeout(Duration::from_secs(1));
    }
    Ok(found)
}

/// The phones found by [`discover_mdns`] as a JSON array (`discover-wifi --json`).
pub fn discovered_json(found: &[DiscoveredDevice]) -> String {
    let list: Vec<serde_json::Value> = found
        .iter()
        .map(|d| {
            serde_json::json!({
                "name": d.name,
                "hostname": d.hostname,
                "addresses": d.addresses.iter().map(|a| a.to_string()).collect::<Vec<_>>(),
                "port": d.port,
            })
        })
        .collect();
    serde_json::Value::Array(list).to_string()
}

/// Point the default route at the TUN link (lower priority than the
/// existing default so we don't cut off the host's own uplink by surprise).
pub fn setup_routing(tun_name: &str) -> Result<()> {
    setup_routing_via(tun_name, TUN_PEER)
}

/// `ip -6` argument lists that give the TUN link its IPv6 address and the
/// default route through the phone, so IPv6 destinations are relayed like
/// IPv4 ones. Same metric as the IPv4 default route.
pub fn ipv6_route_commands(tun_name: &str) -> Vec<Vec<String>> {
    let v = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    vec![
        v(&[
            "-6",
            "addr",
            "add",
            &format!("{TUN_ADDRESS6}/64"),
            "dev",
            tun_name,
            "nodad",
        ]),
        v(&[
            "-6", "route", "add", "default", "via", TUN_PEER6, "dev", tun_name, "metric", "100",
        ]),
    ]
}

/// `netsh interface ipv6` argument lists for the Windows tunnel adapter: its
/// ULA address plus two on-link /1 routes (`::/1`, `8000::/1`) that beat any
/// default route, like the IPv4 `0.0.0.0/1` + `128.0.0.0/1` pair. On-link
/// because Wintun has no neighbour discovery (a gateway would be unreachable).
pub fn windows_ipv6_commands(tun_name: &str) -> Vec<Vec<String>> {
    let iface = format!("interface={tun_name}");
    let mut cmds = vec![vec![
        "interface".to_string(),
        "ipv6".to_string(),
        "add".to_string(),
        "address".to_string(),
        iface.clone(),
        format!("address={TUN_ADDRESS6}/64"),
        "store=active".to_string(),
    ]];
    for prefix in ["::/1", "8000::/1"] {
        cmds.push(
            [
                "interface",
                "ipv6",
                "add",
                "route",
                &format!("prefix={prefix}"),
                &iface,
                "metric=1",
                "store=active",
            ]
            .iter()
            .map(|x| x.to_string())
            .collect(),
        );
    }
    cmds
}

/// macOS and BSD: the commands (program, arguments) that give the TUN link its
/// IPv6 address and send all of IPv6 into it. Two `::/1` + `8000::/1` routes
/// bound to the interface (`-interface`: no neighbour discovery needed on a
/// point-to-point TUN) beat any existing default route without deleting it,
/// like the IPv4 `0.0.0.0/1` + `128.0.0.0/1` pair. They vanish with the
/// interface.
pub fn bsd_ipv6_commands(tun_name: &str) -> Vec<(&'static str, Vec<String>)> {
    let v = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let addr = v(&[tun_name, "inet6", TUN_ADDRESS6, "prefixlen", "64", "alias"]);
    let mut cmds = vec![("ifconfig", addr)];
    for prefix in ["::/1", "8000::/1"] {
        let args = v(&["-n", "add", "-inet6", prefix, "-interface", tun_name]);
        cmds.push(("route", args));
    }
    cmds
}

/// macOS/BSD: configure IPv6 on the TUN link. Failures only warn (IPv6 may
/// be disabled on the host; IPv4 keeps working).
#[cfg(not(any(target_os = "linux", windows)))]
fn setup_bsd_ipv6(tun_name: &str) {
    for (prog, args) in bsd_ipv6_commands(tun_name) {
        match Command::new(prog).args(&args).output() {
            Ok(o) if o.status.success() => {}
            Ok(o) => warn!(
                "`{} {}` failed (IPv6 through the tunnel unavailable): {}",
                prog,
                args.join(" "),
                String::from_utf8_lossy(&o.stderr).trim()
            ),
            Err(e) => warn!("`{} {}` could not run: {}", prog, args.join(" "), e),
        }
    }
}

/// Windows: configure IPv6 on the Wintun adapter. Failures only warn (IPv6
/// may be disabled on the host; IPv4 keeps working).
#[cfg(windows)]
fn setup_windows_ipv6(tun_name: &str) {
    for args in windows_ipv6_commands(tun_name) {
        match Command::new("netsh").args(&args).output() {
            Ok(o) if o.status.success() => {}
            Ok(o) => warn!(
                "`netsh {}` failed (IPv6 through the tunnel unavailable): {}",
                args.join(" "),
                String::from_utf8_lossy(&o.stdout).trim()
            ),
            Err(e) => warn!("`netsh {}` could not run: {}", args.join(" "), e),
        }
    }
}

/// Linux: configure IPv6 on the TUN link. Failures only warn (IPv6 may be
/// disabled on the host; IPv4 keeps working).
#[cfg(target_os = "linux")]
fn setup_ipv6_routing(tun_name: &str) {
    for args in ipv6_route_commands(tun_name) {
        match Command::new("ip").args(&args).output() {
            Ok(o) if o.status.success() => {}
            Ok(o) => warn!(
                "`ip {}` failed (IPv6 through the tunnel unavailable): {}",
                args.join(" "),
                String::from_utf8_lossy(&o.stderr).trim()
            ),
            Err(e) => warn!("`ip {}` could not run: {}", args.join(" "), e),
        }
    }
}

/// [`setup_routing`] with the TUN link's peer address.
pub fn setup_routing_via(tun_name: &str, peer: &str) -> Result<()> {
    info!("Setting up routing for {}...", tun_name);
    #[cfg(target_os = "linux")]
    {
        // No `sysctl net.ipv4.ip_forward=1` here: this computer only sends
        // its own traffic into the TUN device, which needs no forwarding.
        // Flipping it turned the user's machine into a router for every
        // network it is on, and it was never turned back off.
        let output = Command::new("ip")
            .args([
                "route", "add", "default", "via", peer, "dev", tun_name, "metric", "100",
            ])
            .output()
            .context("Failed to run `ip route` (is iproute2 installed?)")?;
        if !output.status.success() {
            warn!(
                "Failed to add default route via {} (may already exist): {}",
                tun_name,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        setup_ipv6_routing(tun_name);
    }
    #[cfg(windows)]
    {
        // Two /1 routes, like macOS/BSD: more specific than any default
        // route, so they win whatever metric Windows gave the other adapters.
        // Bound to the tunnel adapter by name: `route add ... 10.0.0.2`
        // attached the routes to the physical adapter (seen on Windows
        // Server 2022), so traffic never entered the tunnel.
        // A new Wintun address is "Tentative" (duplicate address detection)
        // for a few seconds; traffic sent before it is "Preferred" is lost
        // (CI: DNS and HTTPS failed right after connecting). Wait for it.
        wait_windows_address(tun_name);
        // Next hop 0.0.0.0 = on-link: Wintun is a layer-3 adapter with no
        // neighbour discovery, so a gateway address (the phone's 10.0.0.2)
        // is "unreachable" and nothing would be sent (WireGuard does the same).
        let _ = peer;
        let iface = format!("interface={}", tun_name);
        let hop = "nexthop=0.0.0.0".to_string();
        for prefix in ["prefix=0.0.0.0/1", "prefix=128.0.0.0/1"] {
            let output = Command::new("netsh")
                .args([
                    "interface",
                    "ipv4",
                    "add",
                    "route",
                    prefix,
                    &iface,
                    &hop,
                    "metric=1",
                    "store=active",
                ])
                .output()
                .context("Failed to run netsh")?;
            if !output.status.success() {
                warn!(
                    "Failed to route {} through {}: {}",
                    prefix,
                    tun_name,
                    String::from_utf8_lossy(&output.stdout).trim()
                );
            }
        }
        setup_windows_ipv6(tun_name);
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        // macOS and the BSDs: one default route per routing table, so take
        // over the way VPNs do, with two /1 routes that beat the existing
        // default without deleting it. They vanish with the interface.
        let mut failed = Vec::new();
        for net in ["0.0.0.0/1", "128.0.0.0/1"] {
            let out = Command::new("route")
                .args(["-n", "add", "-net", net, peer])
                .output()
                .context("Failed to run route(8)")?;
            if !out.status.success() {
                failed.push(format!(
                    "{}: {}",
                    net,
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
        }
        if !failed.is_empty() {
            warn!(
                "Failed to route through {}: {}",
                tun_name,
                failed.join("; ")
            );
        }
        setup_bsd_ipv6(tun_name);
    }
    Ok(())
}

/// Wait (up to 15 s) until the adapter's IPv4 address is usable.
#[cfg(windows)]
fn wait_windows_address(tun_name: &str) {
    let iface = format!("interface={}", tun_name);
    for _ in 0..75 {
        let ready = Command::new("netsh")
            .args(["interface", "ipv4", "show", "ipaddresses", &iface])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains("Preferred"))
            .unwrap_or(false);
        if ready {
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    warn!("the address on {} is still not ready after 15 s", tun_name);
}

/// Undo what [`configure_dns`] set up outside the TUN device (macOS: the
/// scutil DNS service; BSD: the resolvconf entry). Routes and Linux/Windows
/// per-link DNS go away with the interface itself.
pub fn cleanup_host(tun_name: &str) {
    #[cfg(target_os = "macos")]
    {
        let _ = scutil(&format!(
            "remove State:/Network/Service/etphonehome-{n}/DNS\nremove State:/Network/Service/etphonehome-{n}/IPv4\n",
            n = tun_name
        ));
    }
    #[cfg(any(
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "netbsd",
        target_os = "openbsd"
    ))]
    {
        let _ = Command::new("resolvconf").args(["-d", tun_name]).output();
    }
    let _ = tun_name;
}

/// Feed commands to scutil(8) on stdin.
#[cfg(target_os = "macos")]
fn scutil(commands: &str) -> Result<()> {
    use std::io::Write as _;
    let mut child = Command::new("scutil")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .context("cannot run scutil")?;
    child
        .stdin
        .take()
        .context("scutil stdin")?
        .write_all(commands.as_bytes())?;
    let st = child.wait()?;
    if !st.success() {
        bail!("scutil exited with {}", st);
    }
    Ok(())
}

/// The scutil script that publishes the tunnel as a network service whose
/// DNS server is the phone's, used for every domain.
#[cfg(any(target_os = "macos", test))]
pub fn macos_dns_script(tun_name: &str, local: &str, peer: &str, dns: &str) -> String {
    format!(
        "d.init\n\
         d.add Addresses * {local}\n\
         d.add DestAddresses * {peer}\n\
         d.add InterfaceName {tun_name}\n\
         d.add Router {peer}\n\
         set State:/Network/Service/etphonehome-{tun_name}/IPv4\n\
         d.init\n\
         d.add ServerAddresses * {dns}\n\
         d.add SupplementalMatchDomains * \"\"\n\
         d.add SupplementalMatchDomainsNoSearch # 1\n\
         d.add SearchOrder # 1\n\
         d.add InterfaceName {tun_name}\n\
         set State:/Network/Service/etphonehome-{tun_name}/DNS\n"
    )
}

/// Point name resolution at the DNS server the phone announced, for names
/// resolved through the tunnel. Without this a computer whose only uplink is
/// the phone keeps asking a DNS server it can no longer reach.
///
/// Linux: per-link systemd-resolved settings (`resolvectl dns/domain`), which
/// disappear with the TUN device; nothing global is touched. Windows: the
/// TUN adapter's DNS server (`netsh`). Elsewhere, or if that fails, a
/// warning says what to configure by hand.
pub fn configure_dns(tun_name: &str, dns: &str) {
    #[cfg(target_os = "linux")]
    {
        let ok = Command::new("resolvectl")
            .args(["dns", tun_name, dns])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if ok {
            let _ = Command::new("resolvectl")
                .args(["domain", tun_name, "~."])
                .output();
            info!("DNS on {} set to {} (systemd-resolved)", tun_name, dns);
        } else {
            warn!(
                "Could not set DNS on {} (no systemd-resolved). If this computer has no other \
                 working DNS server, add `nameserver {}` to /etc/resolv.conf",
                tun_name, dns
            );
        }
    }
    #[cfg(windows)]
    {
        let name = format!("name={}", tun_name);
        let ok = Command::new("netsh")
            .args([
                "interface",
                "ipv4",
                "set",
                "dnsservers",
                &name,
                "static",
                dns,
                "primary",
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if ok {
            info!("DNS on {} set to {}", tun_name, dns);
        } else {
            warn!(
                "Could not set DNS on {} to {} (netsh failed)",
                tun_name, dns
            );
        }
    }
    #[cfg(target_os = "macos")]
    {
        match scutil(&macos_dns_script(tun_name, TUN_ADDRESS, TUN_PEER, dns)) {
            Ok(()) => info!("DNS for {} set to {} (scutil)", tun_name, dns),
            Err(e) => warn!(
                "Could not set DNS to {} with scutil ({:#}); set it in System Settings > Network",
                dns, e
            ),
        }
    }
    #[cfg(any(
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "netbsd",
        target_os = "openbsd"
    ))]
    {
        use std::io::Write as _;
        let ok = Command::new("resolvconf")
            .args(["-a", tun_name])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut c| {
                if let Some(mut i) = c.stdin.take() {
                    writeln!(i, "nameserver {}", dns)?;
                }
                c.wait()
            })
            .map(|st| st.success())
            .unwrap_or(false);
        if ok {
            info!("DNS for {} set to {} (resolvconf)", tun_name, dns);
        } else {
            warn!(
                "Could not set DNS with resolvconf(8); add `nameserver {}` to /etc/resolv.conf",
                dns
            );
        }
    }
    #[cfg(not(any(
        target_os = "linux",
        windows,
        target_os = "macos",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "netbsd",
        target_os = "openbsd"
    )))]
    {
        warn!("Set your DNS server to {} by hand on this platform", dns);
    }
}

/// Create the TUN device (async, so reads and writes run independently).
/// Returns it with the interface name the system gave it.
pub fn create_tun(tun_name: &str) -> Result<(crate::tun_interface::AsyncTun, String)> {
    create_tun_with(tun_name, &host::TunAddressing::default())
}

/// [`create_tun`] with explicit link addresses.
pub fn create_tun_with(
    tun_name: &str,
    addr: &host::TunAddressing,
) -> Result<(crate::tun_interface::AsyncTun, String)> {
    crate::tun_interface::create_link(
        tun_name,
        &addr.local.to_string(),
        &addr.peer.to_string(),
        &addr.netmask().to_string(),
    )
    .context(format!(
        "Failed to create TUN interface '{}'. {}",
        tun_name, TUN_HELP
    ))
}

/// Routers/firewalls on the BSDs (pfSense, OPNsense): every few seconds,
/// put the link's address back if the firewall's interface configuration
/// removed it, then run the up hook again so it re-arms gateway monitoring
/// and routes on the restored link. Elsewhere (and when the client owns the
/// routes itself) nothing reconfigures our interface: no task.
#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    windows
)))]
fn address_keeper(
    host: &HostIntegration,
    ifname: &str,
    hook: &HookInfo,
) -> Option<tokio::task::JoinHandle<()>> {
    if host.manage_routes {
        return None;
    }
    let (ifname, tun, script, hook) = (
        ifname.to_string(),
        host.tun,
        host.up_script.clone(),
        hook.clone(),
    );
    Some(tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        tick.tick().await;
        loop {
            tick.tick().await;
            let (ifname, tun, script, hook) = (ifname.clone(), tun, script.clone(), hook.clone());
            let _ = tokio::task::spawn_blocking(move || {
                match crate::bsdtun::ensure_address(
                    &ifname,
                    &tun.local.to_string(),
                    &tun.peer.to_string(),
                    &tun.netmask().to_string(),
                    1500,
                ) {
                    Ok(true) => {
                        warn!(
                            "{}: its address was removed (interface reconfigured by the system); restored it",
                            ifname
                        );
                        if let Some(script) = &script {
                            host::run_hook(script, "up", &tun, &hook);
                        }
                    }
                    Ok(false) => {}
                    Err(e) => log::debug!("address check on {}: {:#}", ifname, e),
                }
            })
            .await;
        }
    }))
}

#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    windows
))]
fn address_keeper(
    _host: &HostIntegration,
    _ifname: &str,
    _hook: &HookInfo,
) -> Option<tokio::task::JoinHandle<()>> {
    None
}

/// What to check when the TUN device cannot be created, per platform.
#[cfg(target_os = "linux")]
const TUN_HELP: &str = "Run as root (sudo etphonehome ...), make sure the tun module is loaded \
    (sudo modprobe tun) and /dev/net/tun exists. If the interface already exists, pick another \
    name with --interface";
#[cfg(windows)]
const TUN_HELP: &str = "Run as Administrator, and keep wintun.dll next to etphonehome.exe (the \
    installer puts it there). If the adapter already exists, pick another name with --interface";
#[cfg(target_os = "macos")]
const TUN_HELP: &str = "Run as root (sudo etphonehome ...), or connect from the ETPH menu-bar app \
    (its helper runs as root)";
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
const TUN_HELP: &str = "Run as root (sudo/doas etphonehome ...) and make sure the tun driver is \
    available (FreeBSD: kldload if_tun)";

/// ETPH Pro auto-start: what the computer runs on the phone (over USB
/// debugging) when it finds nothing listening. The phone decides: Pro with
/// "Start when the computer asks" on starts USB sharing; free says no.
pub const AUTO_START_CMD: &str =
    "am start -n solutions.errant.etph/com.etphonehome.AutoStartActivity";

/// Auto-start is requested once per plug-in: on the first attempt of this
/// process, and again only after an attempt found no phone on USB (it was
/// unplugged and plugged back). So tapping Stop on the phone with the cable
/// still in is respected: the computer doesn't start it again by itself.
static AUTO_START_ARMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

fn take_auto_start() -> bool {
    AUTO_START_ARMED.swap(false, std::sync::atomic::Ordering::SeqCst)
}

/// An attempt found no phone on USB: the next time it is there counts as a plug-in.
fn phone_absent() {
    AUTO_START_ARMED.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// The `adb` arguments for the auto-start request.
pub fn adb_auto_start_args(serial: Option<&str>) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(s) = serial.filter(|s| !s.trim().is_empty()) {
        args.push("-s".to_string());
        args.push(s.trim().to_string());
    }
    args.push("shell".to_string());
    args.extend(AUTO_START_CMD.split(' ').map(String::from));
    args
}

/// adb forward is up but the phone closed the stream at once: nothing listens.
fn nothing_listening(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<std::io::Error>().is_some_and(|io| {
            matches!(
                io.kind(),
                std::io::ErrorKind::UnexpectedEof
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::BrokenPipe
            )
        }) || c
            .downcast_ref::<crate::protocol::ProtocolError>()
            .is_some_and(|p| matches!(p, crate::protocol::ProtocolError::Io(io) if io.kind() == std::io::ErrorKind::UnexpectedEof))
    })
}

/// Is the adb tool installed? Without it USB goes through the built-in ADB
/// host (usbfs on Linux, libusb on macOS/Windows/BSD), so a computer needs
/// no Android SDK at all.
pub fn adb_tool_available() -> bool {
    Command::new("adb")
        .arg("version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Open the transport for a plan (runs `adb forward` first for USB).
pub async fn open_transport(target: &Target) -> Result<Transport> {
    open_transport_with(target, &HostIntegration::default()).await
}

/// [`open_transport`] with the host's USB settings (adb serial, built-in
/// ADB host).
pub async fn open_transport_with(target: &Target, host: &HostIntegration) -> Result<Transport> {
    match target {
        Target::Tcp { opts, adb_port } => {
            if let Some(port) = adb_port {
                if usb_skips_adb_tool(
                    host,
                    || desktop_wants_accessory(host, Path::new(SYSFS_USB)),
                    adb_tool_available,
                ) {
                    return open_native_usb(*port, host).await;
                }
                if let Err(e) = setup_adb_forwarding_for(*port, host.adb_serial.as_deref()) {
                    phone_absent();
                    return Err(e);
                }
                let armed = take_auto_start();
                let e = match session::connect(opts).await {
                    Ok(t) => return Ok(t),
                    Err(e) => e,
                };
                return if auto_start_applies(armed, &e) {
                    info!("Nothing listens on the phone: asking it to start ETPH (auto-start, ETPH Pro)");
                    let r = Command::new("adb")
                        .args(adb_auto_start_args(host.adb_serial.as_deref()))
                        .output();
                    if let Ok(o) = &r {
                        info!("phone: {}", String::from_utf8_lossy(&o.stdout).trim());
                    }
                    let mut last = e;
                    for _ in 0..8 {
                        tokio::time::sleep(Duration::from_millis(750)).await;
                        match session::connect(opts).await {
                            Ok(t) => return Ok(t),
                            Err(e) => last = e,
                        }
                    }
                    Err(last.context(
                            "auto-start requested; the phone did not start sharing (ETPH Pro and \"Start when \
                             the computer asks\" are needed on the phone, otherwise tap Start)",
                        ))
                } else {
                    Err(e)
                };
            }
            session::connect(opts).await
        }
        Target::Bluetooth { address, token } => connect_bluetooth(address, token.clone()).await,
        Target::Auto { usb_port, wifi } => {
            if auto_uses_usb(host, || {
                usb_phone_present(
                    Path::new(SYSFS_USB),
                    host.adb_serial.as_deref(),
                    host.usb_link,
                )
            }) {
                info!("Phone on USB: using it");
                return open_native_usb(*usb_port, host).await;
            }
            match wifi {
                Some(w) => session::connect(w).await,
                None => bail!(
                    "no phone on the USB port (plug it in with a data cable and unlock it), and no WiFi \
                     phone configured"
                ),
            }
        }
    }
}

/// Where Linux lists USB devices.
pub const SYSFS_USB: &str = "/sys/bus/usb/devices";

/// USB without the adb tool (built-in ADB host or accessory link): asked
/// for, adbd over TCP, a phone that wants the accessory link, or no adb tool
/// installed. `wants_accessory` and `adb_tool` are only asked when needed.
fn usb_skips_adb_tool(
    host: &HostIntegration,
    wants_accessory: impl FnOnce() -> bool,
    adb_tool: impl FnOnce() -> bool,
) -> bool {
    host.usb_native || host.adb_tcp.is_some() || wants_accessory() || !adb_tool()
}

/// Auto-start (ETPH Pro) is worth asking for: first attempt since the phone
/// was plugged in, and the phone closed the forwarded port at once.
fn auto_start_applies(armed: bool, e: &anyhow::Error) -> bool {
    armed && nothing_listening(e)
}

/// Router `Auto` target: USB when adbd over TCP is configured or a phone is
/// plugged in (`phone_present` is only asked when needed), otherwise WiFi.
fn auto_uses_usb(host: &HostIntegration, phone_present: impl FnOnce() -> bool) -> bool {
    host.adb_tcp.is_some() || phone_present()
}

/// Desktop `etphonehome usb` (adb tool): use the accessory link instead
/// when the phone has no USB debugging but may be an Android phone, and we
/// can open USB devices (root).
fn desktop_wants_accessory(host: &HostIntegration, sysfs: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: geteuid has no preconditions.
        wants_accessory_in(sysfs, host, unsafe { libc::geteuid() })
    }
    #[cfg(not(target_os = "linux"))]
    {
        // The accessory link is Linux-only for now; elsewhere USB is ADB.
        let _ = (host, sysfs);
        false
    }
}

/// [`desktop_wants_accessory`] for user `euid` (only root can open USB devices).
#[cfg(target_os = "linux")]
fn wants_accessory_in(sysfs: &Path, host: &HostIntegration, euid: u32) -> bool {
    match host.usb_link {
        UsbLinkMode::Adb => false,
        UsbLinkMode::Aoa => true,
        UsbLinkMode::Auto => {
            let serial = host.adb_serial.as_deref();
            euid == 0
                && crate::adb::usb::pick(&crate::adb::usb::find_devices(sysfs), serial).is_err()
                && !aoa_candidates(sysfs, serial).is_empty()
        }
    }
}

/// Is a phone plugged in (Linux: `sysfs`)? With USB debugging, or (unless
/// `link` is ADB only) any device that may be a phone for the accessory link.
pub fn usb_phone_present(sysfs: &Path, serial: Option<&str>, link: UsbLinkMode) -> bool {
    #[cfg(target_os = "linux")]
    {
        let devs = crate::adb::usb::find_devices(sysfs);
        if crate::adb::usb::pick(&devs, serial).is_ok() {
            return true;
        }
        link != UsbLinkMode::Adb && !aoa_candidates(sysfs, serial).is_empty()
    }
    #[cfg(all(not(target_os = "linux"), feature = "usb-libusb"))]
    {
        let _ = (link, sysfs);
        let devs = crate::adb::usb::find_devices();
        crate::adb::usb::pick(&devs, serial).is_ok()
    }
    #[cfg(not(any(target_os = "linux", feature = "usb-libusb")))]
    {
        let _ = (serial, link, sysfs);
        false
    }
}

/// How a USB phone is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UsbLinkMode {
    /// Accessory link (no USB debugging needed) when the phone offers it,
    /// otherwise ADB.
    #[default]
    Auto,
    /// Android Open Accessory only.
    Aoa,
    /// ADB (USB debugging) only.
    Adb,
}

impl std::str::FromStr for UsbLinkMode {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(Self::Auto),
            "aoa" | "accessory" => Ok(Self::Aoa),
            "adb" => Ok(Self::Adb),
            o => Err(format!("unknown USB link '{o}' (auto, aoa or adb)")),
        }
    }
}

/// Phones for the accessory link, already-switched ones first.
#[cfg(target_os = "linux")]
fn aoa_candidates(sysfs: &std::path::Path, serial: Option<&str>) -> Vec<crate::aoa::usb::UsbDev> {
    let serial = serial.map(str::trim).filter(|s| !s.is_empty());
    let mut c: Vec<_> = crate::aoa::usb::scan(sysfs)
        .into_iter()
        .filter(|d| d.is_accessory() || d.maybe_phone())
        .filter(|d| serial.is_none_or(|s| d.serial == s))
        .collect();
    c.sort_by_key(|d| !d.is_accessory());
    c
}

/// Ports where the accessory link was tried and the phone answered only
/// over ADB (an ETPH without accessory support): don't wait on them again
/// until the phone is unplugged.
#[cfg(target_os = "linux")]
static ADB_ONLY_PORTS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

#[cfg(target_os = "linux")]
enum AoaOutcome {
    Stream(tokio::io::DuplexStream, String),
    UseAdb,
}

/// The accessory link: switch the phone if needed, open it, run the
/// preamble. Blocking.
#[cfg(target_os = "linux")]
fn aoa_connect(
    sysfs: &Path,
    serial: Option<&str>,
    mode: UsbLinkMode,
    observer: &dyn crate::adb::AuthObserver,
) -> Result<AoaOutcome> {
    use crate::aoa::usb::{wait_for_accessory, AccessoryLink, UsbControl};
    let cands = aoa_candidates(sysfs, serial);
    {
        let mut adb_only = ADB_ONLY_PORTS.lock().unwrap();
        adb_only.retain(|p| cands.iter().any(|d| &d.port == p));
    }
    let Some(dev) = cands.into_iter().next() else {
        if mode == UsbLinkMode::Aoa {
            phone_absent();
            bail!("no phone on the USB port (plug it in with a data cable and unlock it)");
        }
        return Ok(AoaOutcome::UseAdb);
    };
    if aoa_falls_back(dev.has_adb(), mode) {
        // An ETPH without accessory support answered here before: ADB right away.
        if ADB_ONLY_PORTS.lock().unwrap().contains(&dev.port) {
            return Ok(AoaOutcome::UseAdb);
        }
    }
    let name = dev.name();
    let acc = if dev.is_accessory() {
        dev
    } else {
        let ctrl = UsbControl::open(&dev)
            .with_context(|| format!("cannot open {} (run as root)", dev.dev_node.display()))?;
        let id = crate::identity::current();
        match crate::aoa::start_accessory(
            &ctrl,
            &crate::aoa::AccessoryStrings::etph(&id.name, id.router),
        ) {
            Ok(v) => info!(
                "Phone on USB: {name} (port {}), switching it to accessory mode (AOA {v})",
                dev.port
            ),
            Err(e) => {
                if aoa_falls_back(dev.has_adb(), mode) {
                    info!("{name}: no accessory mode ({e}); using USB debugging");
                    return Ok(AoaOutcome::UseAdb);
                }
                bail!(
                    "Phone found ({name}), but it answers neither as a USB accessory nor with USB debugging ({e}). \
                     Unlock it and use a data cable; on Samsung turn off Auto Blocker (Settings > Security and \
                     privacy > Auto Blocker)"
                )
            }
        }
        drop(ctrl);
        wait_for_accessory(sysfs, &dev.port, Duration::from_secs(10)).with_context(|| {
            format!("Phone found ({name}), but it did not come back as a USB accessory (unplug it and plug it back in)")
        })?
    };
    let link = std::sync::Arc::new(
        AccessoryLink::open(&acc)
            .with_context(|| format!("cannot open {} (run as root)", acc.dev_node.display()))?,
    );
    let fallback = aoa_falls_back(acc.has_adb(), mode);
    let wait = if fallback {
        Duration::from_secs(20)
    } else {
        Duration::from_secs(120)
    };
    let msg =
        format!("Phone found ({name}) - open ETPH on the phone and tap OK on \"Open ETPH ...?\"");
    match crate::aoa::preamble::host_handshake(
        &*link,
        crate::aoa::preamble::new_nonce(),
        wait,
        &|| {
            info!("{msg}");
            observer.waiting_on_phone(&msg);
        },
    ) {
        Ok(rest) => {
            info!("Accessory link to {name} open (USB, no USB debugging needed)");
            Ok(AoaOutcome::Stream(
                crate::aoa::preamble::bridge(link, rest, 16384),
                name,
            ))
        }
        Err(e) => {
            if fallback {
                info!(
                    "{name}: ETPH did not answer on the accessory link ({e}); using USB debugging"
                );
                ADB_ONLY_PORTS.lock().unwrap().push(acc.port.clone());
                return Ok(AoaOutcome::UseAdb);
            }
            Err(e.context(format!(
                "Phone found ({name}) - open ETPH on the phone and tap OK"
            )))
        }
    }
}

/// `Auto` mode with USB debugging on the phone: when the accessory link
/// doesn't work out, use ADB instead of failing.
#[cfg(target_os = "linux")]
fn aoa_falls_back(has_adb: bool, mode: UsbLinkMode) -> bool {
    has_adb && mode == UsbLinkMode::Auto
}

fn this_host_name() -> String {
    let h = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .or_else(sys_hostname)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "router".into());
    format!("etph@{h}")
}

/// The host name from the OS (macOS, BSD, Windows), for the adb key comment.
fn sys_hostname() -> Option<String> {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: gethostname writes at most buf.len() bytes.
        if unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) } == 0 {
            let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            return Some(String::from_utf8_lossy(&buf[..n]).to_string());
        }
        None
    }
    #[cfg(not(unix))]
    {
        std::env::var("COMPUTERNAME").ok()
    }
}

/// USB without the adb tool: the accessory link (AOA, no USB debugging
/// needed) when the phone offers it, else the built-in ADB host -- the
/// phone's adb interface via usbfs (or adbd over TCP with `adb_tcp`),
/// authenticated with this device's adb key, then a stream to the app's
/// loopback port.
async fn open_native_usb(port: u16, host: &HostIntegration) -> Result<Transport> {
    #[cfg(target_os = "linux")]
    if tries_accessory_first(host) {
        let serial = host.adb_serial.clone();
        let mode = host.usb_link;
        let status = host.status.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            let observer: &dyn crate::adb::AuthObserver = match &status {
                Some(st) => &**st,
                None => &crate::adb::NoObserver,
            };
            aoa_connect(Path::new(SYSFS_USB), serial.as_deref(), mode, observer)
        })
        .await
        .context("accessory task failed")??;
        if let AoaOutcome::Stream(io, name) = outcome {
            let mut t =
                session::handshake_stream(io, capabilities::USB, None, Duration::from_secs(30))
                    .await?;
            if t.handshake.device_name.is_none() {
                t.handshake.device_name = Some(name);
            }
            return Ok(t);
        }
    }
    open_adb_usb(port, host).await
}

/// Built-in USB host: try the accessory link first (Linux), unless adbd over
/// TCP is configured or the link is ADB only.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn tries_accessory_first(host: &HostIntegration) -> bool {
    host.adb_tcp.is_none() && host.usb_link != UsbLinkMode::Adb
}

/// Opening the phone's adb interface failed: EBUSY means an adb server holds it.
#[cfg(target_os = "linux")]
fn usb_open_error(e: std::io::Error, node: &Path) -> anyhow::Error {
    if e.raw_os_error() == Some(libc::EBUSY) {
        anyhow::anyhow!(
            "the phone's USB debugging interface is in use by another program (an adb \
             server: run `adb kill-server`)"
        )
    } else {
        anyhow::Error::new(e).context(format!("cannot open {} (run as root)", node.display()))
    }
}

/// USB through the built-in ADB host (see [`open_native_usb`]).
async fn open_adb_usb(port: u16, host: &HostIntegration) -> Result<Transport> {
    let serial = host.adb_serial.clone();
    let adb_tcp = host.adb_tcp.clone();
    let status = host.status.clone();
    let stream = tokio::task::spawn_blocking(move || -> Result<crate::adb::AdbStream> {
        // Find the phone before touching the key: creating a key takes a
        // while on router CPUs and is pointless with nothing plugged in.
        let link: std::sync::Arc<dyn crate::adb::Link> = match adb_tcp {
            Some(addr) => std::sync::Arc::new(crate::adb::TcpLink::connect(
                &addr,
                Duration::from_secs(10),
            )?),
            None => {
                #[cfg(target_os = "linux")]
                {
                    let devs = crate::adb::usb::find_devices(Path::new(SYSFS_USB));
                    let dev = crate::adb::usb::pick(&devs, serial.as_deref())
                        .inspect_err(|_| phone_absent())?;
                    info!("Phone on USB: {} (serial {})", dev.product, dev.serial);
                    std::sync::Arc::new(
                        crate::adb::usb::UsbLink::open(&dev)
                            .map_err(|e| usb_open_error(e, &dev.dev_node))?,
                    )
                }
                #[cfg(all(not(target_os = "linux"), feature = "usb-libusb"))]
                {
                    let devs = crate::adb::usb::find_devices();
                    let dev = crate::adb::usb::pick(&devs, serial.as_deref())
                        .inspect_err(|_| phone_absent())?;
                    info!("Phone on USB: {} (serial {})", dev.product, dev.serial);
                    std::sync::Arc::new(crate::adb::usb::UsbLink::open(&dev).with_context(
                        || format!("cannot open the phone on USB port {}", dev.sysfs),
                    )?)
                }
                #[cfg(not(any(target_os = "linux", feature = "usb-libusb")))]
                {
                    let _ = serial;
                    bail!("this build has no USB support; use the adb tool on this platform")
                }
            }
        };
        let key = crate::adb::key::AdbKey::load_or_create(
            &crate::adb::key::default_dir(),
            &this_host_name(),
        )?;
        let observer: &dyn crate::adb::AuthObserver = match &status {
            Some(st) => &**st,
            None => &crate::adb::NoObserver,
        };
        let auto = take_auto_start().then_some(AUTO_START_CMD);
        crate::adb::open_stream_with_auto_start(
            link,
            &key,
            observer,
            Duration::from_secs(120),
            &format!("tcp:{port}"),
            auto,
        )
    })
    .await
    .context("adb task failed")??;
    let model = stream.connected.model();
    let mut t =
        session::handshake_stream(stream.io, capabilities::USB, None, Duration::from_secs(30))
            .await?;
    if t.handshake.device_name.is_none() {
        t.handshake.device_name = model;
    }
    Ok(t)
}

/// The app's RFCOMM service UUID (`TetherService.BLUETOOTH_UUID` on the
/// phone). Android hands out RFCOMM channels dynamically (channel 6 on a
/// Galaxy Note20, not 1), so the desktop must not guess a channel: BlueZ
/// looks the service up over SDP when we ask it to connect this profile.
pub const BLUETOOTH_SERVICE_UUID: &str = "6b1c0f53-4e3a-4d7e-9c5b-455450484f4e";

/// Pick the phone among the paired devices whose name matched `wanted`.
/// `paired` lists every paired device, for the error message.
pub fn pick_bluetooth_device<A: std::fmt::Display + Copy>(
    wanted: &str,
    matches: &[A],
    paired: &[String],
) -> Result<A> {
    match matches {
        [one] => Ok(*one),
        [] if paired.is_empty() => bail!(
            "No paired Bluetooth device is called \"{wanted}\" (no device is paired at all). Pair the \
             phone first: bluetoothctl, then `scan on`, `pair <address>`, `trust <address>`"
        ),
        [] => bail!(
            "No paired Bluetooth device is called \"{wanted}\". Paired devices: {}. Use one of \
             these names or addresses",
            paired.join(", ")
        ),
        many => bail!(
            "Several paired Bluetooth devices are called \"{wanted}\" ({}); use the address instead",
            many.iter().map(|a| a.to_string()).collect::<Vec<_>>().join(", ")
        ),
    }
}

/// `--address` takes the phone's MAC address or its name as paired (the app
/// can't show its own MAC: Android returns 02:00:00:00:00:00 to apps).
#[cfg(all(target_os = "linux", feature = "bluetooth"))]
async fn resolve_bluetooth_device(
    adapter: &bluer::Adapter,
    wanted: &str,
) -> Result<bluer::Address> {
    if let Ok(addr) = wanted.parse::<bluer::Address>() {
        return Ok(addr);
    }
    let mut matches = Vec::new();
    let mut paired = Vec::new();
    for addr in adapter.device_addresses().await? {
        let dev = adapter.device(addr)?;
        if !dev.is_paired().await.unwrap_or(false) {
            continue;
        }
        let alias = dev.alias().await.unwrap_or_default();
        let name = dev.name().await.ok().flatten().unwrap_or_default();
        if alias.trim().eq_ignore_ascii_case(wanted.trim())
            || name.trim().eq_ignore_ascii_case(wanted.trim())
        {
            matches.push(addr);
        }
        paired.push(format!("\"{alias}\" ({addr})"));
    }
    pick_bluetooth_device(wanted, &matches, &paired)
}

/// An RFCOMM stream BlueZ connected for our client profile. The profile
/// registration lives as long as the stream (dropping it unregisters the
/// profile, and BlueZ would tear the connection down).
#[cfg(all(target_os = "linux", feature = "bluetooth"))]
struct ProfileStream {
    stream: bluer::rfcomm::Stream,
    _profile: Box<bluer::rfcomm::ProfileHandle>,
}

#[cfg(all(target_os = "linux", feature = "bluetooth"))]
impl tokio::io::AsyncRead for ProfileStream {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.get_mut().stream).poll_read(cx, buf)
    }
}

#[cfg(all(target_os = "linux", feature = "bluetooth"))]
impl tokio::io::AsyncWrite for ProfileStream {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.get_mut().stream).poll_write(cx, buf)
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }
}

#[cfg(all(target_os = "linux", feature = "bluetooth"))]
async fn connect_bluetooth(address: &str, token: Option<String>) -> Result<Transport> {
    use futures::StreamExt;
    if token.is_none() {
        warn!(
            "No Bluetooth token given (--token or auth.bluetooth_token); the Android app \
             rejects unauthenticated Bluetooth handshakes"
        );
    }
    let session = bluer::Session::new()
        .await
        .context("Failed to create BlueZ session. Is the bluetooth service running?")?;
    let adapter = session
        .default_adapter()
        .await
        .context("No Bluetooth adapter found")?;
    info!("Using Bluetooth adapter {}", adapter.name());
    let bt_addr = resolve_bluetooth_device(&adapter, address).await?;
    let uuid: bluer::Uuid = BLUETOOTH_SERVICE_UUID.parse().expect("valid UUID");
    // BlueZ owns the RFCOMM socket: it finds the app's channel over SDP and
    // passes us the connected socket (which also works from a container
    // with its own network namespace, where AF_BLUETOOTH can't be opened).
    let profile = session
        .register_profile(bluer::rfcomm::Profile {
            uuid,
            name: Some("ETPhoneHome desktop".to_string()),
            role: Some(bluer::rfcomm::Role::Client),
            require_authentication: Some(true),
            require_authorization: Some(false),
            auto_connect: Some(false),
            ..Default::default()
        })
        .await
        .context("Failed to register the ETPhoneHome Bluetooth profile with BlueZ")?;
    let mut profile = Box::new(profile);
    let device = adapter.device(bt_addr)?;
    let hint = format!(
        "Pair and trust the phone first (bluetoothctl pair {0}; bluetoothctl trust {0}) and \
         start the app in Bluetooth mode",
        bt_addr
    );
    let connect = device.connect_profile(&uuid);
    tokio::pin!(connect);
    let mut connect_done = false;
    let stream = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            tokio::select! {
                r = &mut connect, if !connect_done => {
                    r.map_err(|e| anyhow::anyhow!("Failed to connect to Bluetooth device {bt_addr}: {e}. {hint}"))?;
                    connect_done = true;
                }
                req = profile.next() => {
                    let req = req.context("BlueZ dropped the Bluetooth profile")?;
                    return req.accept().map_err(anyhow::Error::from);
                }
            }
        }
    })
    .await
    .context(format!("Timed out connecting to Bluetooth device {bt_addr}"))??;
    info!("Bluetooth RFCOMM connection established with {}", bt_addr);
    session::handshake_stream(
        ProfileStream {
            stream,
            _profile: profile,
        },
        capabilities::BLUETOOTH,
        token,
        Duration::from_secs(30),
    )
    .await
}

#[cfg(not(all(target_os = "linux", feature = "bluetooth")))]
async fn connect_bluetooth(address: &str, _token: Option<String>) -> Result<Transport> {
    if cfg!(target_os = "linux") {
        bail!(
            "Bluetooth tethering to {} is not built into this client (the OpenWrt/router build \
             has no BlueZ support). Use USB or WiFi.",
            address
        )
    }
    bail!(
        "Bluetooth tethering to {} is only supported on Linux (BlueZ). Use USB or WiFi on \
         this platform.",
        address
    )
}

/// Short name of a plan's transport ("usb", "wifi", "bluetooth").
pub fn transport_name(target: &Target) -> &'static str {
    match target {
        Target::Tcp {
            adb_port: Some(_), ..
        } => "usb",
        Target::Tcp { .. } => "wifi",
        Target::Bluetooth { .. } => "bluetooth",
        Target::Auto { .. } => "auto",
    }
}

/// Where a plan connects to, for logs and the status file.
pub fn target_label(target: &Target) -> String {
    match target {
        Target::Tcp { opts, .. } => opts.addr.to_string(),
        Target::Bluetooth { address, .. } => address.clone(),
        Target::Auto { usb_port, wifi } => match wifi {
            Some(w) => format!("USB (port {usb_port}) or {}", w.addr),
            None => format!("USB (port {usb_port})"),
        },
    }
}

/// Run one session: connect, bring up TUN + routes, forward until done.
pub async fn run_session<F>(
    plan: &SessionPlan,
    service: Option<ConnectionService>,
    shutdown: F,
) -> Result<SessionEnd>
where
    F: Future<Output = ()> + Send,
{
    let host = &plan.host;
    let usb_now = plan_uses_usb(&plan.target, host, || {
        usb_phone_present(
            Path::new(SYSFS_USB),
            host.adb_serial.as_deref(),
            host.usb_link,
        )
    });
    let transport = open_transport_with(&plan.target, host).await?;
    let (tun, ifname) = create_tun_with(&plan.tun_name, &host.tun)?;
    let dns = chosen_dns(&transport.handshake, host.dns_override);
    let device = transport.handshake.device_name.clone();
    let phone_pro = transport.handshake.phone_has_pro();
    if host.manage_routes {
        if let Err(e) = setup_routing_via(&ifname, &host.tun.peer.to_string()) {
            warn!("Routing setup failed (connection may still work): {:#}", e);
        }
        if let Some(dns) = dns {
            configure_dns(&ifname, &dns.to_string());
        }
    }
    let (encrypted, transport_label) = link_facts(&plan.target, usb_now);
    let mut hook = HookInfo {
        ifname: ifname.clone(),
        transport: transport_label.to_string(),
        dns,
        device: device.clone(),
        reason: None,
    };
    if let Some(d) = &device {
        info!("Phone: {}", d);
    }
    info!("Tethering connection established on {}", ifname);
    if let Target::Tcp { opts, .. } = &plan.target {
        info!(
            "Transport security: {}",
            if opts.tls {
                "ENCRYPTED (cert-pinned TLS 1.3)"
            } else {
                "PLAINTEXT"
            }
        );
    }
    if let Some(script) = &host.up_script {
        host::run_hook(script, "up", &host.tun, &hook);
    }
    let address_keeper = address_keeper(host, &ifname, &hook);
    // The status file needs live byte counters; the forwarding loop
    // publishes them through a ConnectionService (the GUI's, or our own).
    let service = service.or_else(|| host.status.as_ref().map(|_| ConnectionService::new()));
    let status_pump = match (&host.status, &service) {
        (Some(st), Some(svc)) => {
            st.interface(&ifname);
            st.connected(device.clone(), encrypted);
            st.phone_pro(phone_pro);
            let st = st.clone();
            let svc = svc.clone();
            Some(tokio::spawn(async move {
                let mut tick = tokio::time::interval(host::STATUS_INTERVAL);
                loop {
                    tick.tick().await;
                    let s = svc.stats();
                    st.traffic(s.bytes_sent, s.bytes_received);
                }
            }))
        }
        _ => None,
    };
    let result = session::forward(transport, tun, forward_options(plan, &service), shutdown).await;
    if let Some(p) = status_pump {
        p.abort();
    }
    if let Some(k) = address_keeper {
        k.abort();
    }
    if host.manage_routes {
        cleanup_host(&ifname);
    }
    // `forward` consumed the TUN device: it is gone by now, so the down
    // hook sees the same state as pppd's ip-down.
    hook.reason = Some(match &result {
        Ok((end, _)) => format!("{:?}", end),
        Err(e) => format!("{:#}", e),
    });
    if let Some(st) = &host.status {
        if let Ok((_, stats)) = &result {
            st.traffic(stats.bytes_sent, stats.bytes_received);
        }
        st.session_ended(hook.reason.as_deref().unwrap_or(""));
    }
    if let Some(script) = &host.down_script {
        host::run_hook(script, "down", &host.tun, &hook);
    }
    let (end, _) = result?;
    Ok(end)
}

/// Whether this attempt of `target` goes over USB (`phone_present` is only
/// asked for an `Auto` target).
fn plan_uses_usb(
    target: &Target,
    host: &HostIntegration,
    phone_present: impl FnOnce() -> bool,
) -> bool {
    match target {
        Target::Tcp { adb_port, .. } => adb_port.is_some(),
        Target::Auto { .. } => auto_uses_usb(host, phone_present),
        Target::Bluetooth { .. } => false,
    }
}

/// The DNS server for the tunnel: the user's `--dns`, else the phone's.
fn chosen_dns(
    h: &crate::protocol::HandshakeResponse,
    over: Option<std::net::Ipv4Addr>,
) -> Option<std::net::Ipv4Addr> {
    over.filter(|a| !a.is_unspecified())
        .or_else(|| announced_dns(h))
}

/// The DNS server the phone announced (0 = none).
fn announced_dns(h: &crate::protocol::HandshakeResponse) -> Option<std::net::Ipv4Addr> {
    (h.dns != 0).then(|| std::net::Ipv4Addr::from(h.dns))
}

/// Whether the link is encrypted, and its transport name for hooks/status.
/// USB is a cable: "encrypted" only describes TLS over WiFi (and Bluetooth's
/// own link encryption).
fn link_facts(target: &Target, usb_now: bool) -> (bool, &'static str) {
    match target {
        Target::Tcp { opts, .. } => (opts.tls, transport_name(target)),
        Target::Bluetooth { .. } => (true, "bluetooth"),
        Target::Auto { wifi, .. } => match (usb_now, wifi) {
            (true, _) => (false, "usb"),
            (false, w) => (w.as_ref().is_some_and(|w| w.tls), "wifi"),
        },
    }
}

/// The forwarding loop's options for `plan`: its traffic filter, live stats to `service`.
fn forward_options(plan: &SessionPlan, service: &Option<ConnectionService>) -> ForwardOptions {
    ForwardOptions {
        filter: plan.filter.clone(),
        service: service.clone(),
        ..Default::default()
    }
}

/// Auto-reconnect policy. `max_retries == 0` means retry forever.
#[derive(Debug, Clone, Copy)]
pub struct RetryPolicy {
    pub reconnect: bool,
    pub max_retries: u32,
}

/// A shutdown signal that fires once (Ctrl-C, GUI Disconnect).
pub fn shutdown_channel() -> (watch::Sender<bool>, watch::Receiver<bool>) {
    watch::channel(false)
}

/// Resolves when `rx` has been set to `true` (or its sender is dropped).
pub async fn wait_shutdown(mut rx: watch::Receiver<bool>) {
    let _ = rx.wait_for(|v| *v).await;
}

/// Shutdown receiver wired to Ctrl-C and (Unix) SIGTERM, which is how
/// service managers stop the client (OpenWrt netifd/procd, systemd): the
/// phone still gets a Disconnect instead of waiting for its idle timeout.
pub fn ctrl_c_shutdown() -> watch::Receiver<bool> {
    let (tx, rx) = shutdown_channel();
    tokio::spawn(async move {
        #[cfg(unix)]
        let what = {
            use tokio::signal::unix::{signal, SignalKind};
            match signal(SignalKind::terminate()) {
                Ok(mut term) => tokio::select! {
                    r = tokio::signal::ctrl_c() => match r { Ok(()) => "Ctrl-C", Err(_) => return },
                    _ = term.recv() => "SIGTERM",
                },
                Err(_) => match tokio::signal::ctrl_c().await {
                    Ok(()) => "Ctrl-C",
                    Err(_) => return,
                },
            }
        };
        #[cfg(not(unix))]
        let what = match tokio::signal::ctrl_c().await {
            Ok(()) => "Ctrl-C",
            Err(_) => return,
        };
        info!("{} received, disconnecting...", what);
        let _ = tx.send(true);
    });
    rx
}

/// Errors no retry can fix: the phone speaks another protocol major
/// version, or rejected our token (or our plaintext connection). Retrying
/// these forever just hides the reason behind a reconnect loop.
pub fn is_permanent(e: &anyhow::Error) -> bool {
    use crate::protocol::{ErrorCode, ProtocolError};
    e.chain().any(|c| {
        matches!(
            c.downcast_ref::<ProtocolError>(),
            Some(ProtocolError::VersionMismatch { .. })
                | Some(ProtocolError::PeerError {
                    code: ErrorCode::ProtocolVersion | ErrorCode::AuthFailed,
                    ..
                })
        )
    })
}

/// The phone refused us because it needs ETPH Pro (Wi-Fi/Bluetooth, a router,
/// or a second computer on the free version). Returns the phone's message.
/// Not permanent: buying Pro on the phone, or forgetting the other computer
/// there, fixes it without touching this client, so it keeps retrying slowly.
pub fn pro_required(e: &anyhow::Error) -> Option<String> {
    use crate::protocol::{ErrorCode, ProtocolError};
    e.chain()
        .find_map(|c| match c.downcast_ref::<ProtocolError>() {
            Some(ProtocolError::PeerError {
                code: ErrorCode::ProRequired,
                message,
            }) => Some(message.clone()),
            // Phones that predate this client's error code table still say it in words.
            Some(ProtocolError::PeerError { message, .. })
                if message.starts_with("Pro required on the phone") =>
            {
                Some(message.clone())
            }
            _ => None,
        })
}

/// Run `attempt` with auto-reconnect and exponential backoff (1, 2, 4 ...
/// capped at 60 s). Stops on shutdown, on a cancelled session, or when the
/// retry budget is used up (returning the last error, if the last attempt
/// failed). Each attempt receives the 1-based attempt number.
pub async fn run_with_retry<A, Fut>(
    policy: RetryPolicy,
    shutdown: watch::Receiver<bool>,
    service: Option<ConnectionService>,
    mut attempt: A,
) -> Result<()>
where
    A: FnMut(u32) -> Fut,
    Fut: Future<Output = Result<SessionEnd>>,
{
    // `n` numbers attempts for the UI; `failed` counts attempts since the
    // last session that actually came up. The retry budget and the backoff
    // use `failed`: a laptop whose WiFi blips five times over a day is not
    // out of retries, and its first reconnect waits 1 s, not 60 s. (Both
    // used the lifetime attempt count before.)
    let mut n: u32 = 0;
    let mut failed: u32 = 0;
    loop {
        n += 1;
        let fut = attempt(n);
        tokio::pin!(fut);
        let result = tokio::select! {
            r = &mut fut => r,
            _ = wait_shutdown(shutdown.clone()) => {
                // The attempt sees the same shutdown signal (the forwarding
                // loop uses it to send Disconnect to the phone). Give it a
                // moment to finish that instead of dropping it mid-send; only
                // a still-connecting attempt gets cut off.
                match tokio::time::timeout(Duration::from_secs(3), &mut fut).await {
                    Ok(r) => r,
                    Err(_) => Ok(SessionEnd::Cancelled),
                }
            }
        };
        let stopping = *shutdown.borrow();
        let retry = !stopping
            && match &result {
                Ok(end) => {
                    info!("Connection closed: {:?}", end);
                    failed = 0;
                    end.should_reconnect()
                }
                Err(e) if pro_required(e).is_some() => {
                    let hint =
                        crate::identity::pro_required_hint(&pro_required(e).unwrap_or_default());
                    error!("{}", hint);
                    if let Some(svc) = &service {
                        svc.set_state(ConnectionState::Error { message: hint });
                    }
                    // Slow retries: it starts working once Pro is bought on the phone.
                    failed += 1;
                    true
                }
                Err(e) if is_permanent(e) => {
                    error!("Connection failed: {:#}", e);
                    error!(
                        "Not retrying: this will not fix itself (update the app or this client so \
                         both speak the same protocol version, or use the token the app shows)"
                    );
                    false
                }
                Err(e) => {
                    error!("Connection failed: {:#}", e);
                    failed += 1;
                    true
                }
            };
        let budget_left = policy.max_retries == 0 || failed < policy.max_retries;
        if !(policy.reconnect && retry && budget_left) {
            if let Some(svc) = &service {
                svc.set_state(match &result {
                    Err(e) => ConnectionState::Error {
                        message: format!("{:#}", e),
                    },
                    Ok(_) => ConnectionState::Disconnected,
                });
            }
            return match result {
                Ok(_) => Ok(()),
                Err(e) if policy.reconnect => {
                    Err(e.context(format!("giving up after {} connection attempt(s)", n)))
                }
                Err(e) => Err(e),
            };
        }
        let waiting_for_pro = matches!(&result, Err(e) if pro_required(e).is_some());
        let delay = if waiting_for_pro {
            Duration::from_secs(60)
        } else {
            ConnectionService::calculate_retry_delay(failed)
        };
        info!(
            "Reconnecting in {}s (attempt {} of {})...",
            delay.as_secs(),
            failed + 1,
            if policy.max_retries == 0 {
                "∞".to_string()
            } else {
                policy.max_retries.to_string()
            }
        );
        if let (Some(svc), false) = (&service, waiting_for_pro) {
            if let Some(profile) = svc.current_profile() {
                svc.set_state(ConnectionState::Reconnecting {
                    profile,
                    attempt: n + 1,
                    delay_secs: delay.as_secs(),
                });
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = host::retry_requested() => info!("Retrying now"),
            _ = wait_shutdown(shutdown.clone()) => {
                if let Some(svc) = &service { svc.set_state(ConnectionState::Disconnected); }
                return Ok(());
            }
        }
    }
}

/// Connect a saved profile with auto-reconnect, reporting state/stats to
/// `service` (used by the GUI; the CLI passes `None`).
pub async fn connect_profile(
    config: &Config,
    profile: &Profile,
    tun_name: &str,
    policy: RetryPolicy,
    shutdown: watch::Receiver<bool>,
    service: Option<ConnectionService>,
) -> Result<()> {
    let plan = plan_for_profile(config, profile, tun_name).await?;
    run_plan(&plan, policy, shutdown, service, Some(profile.clone())).await
}

/// Run a plan with auto-reconnect.
pub async fn run_plan(
    plan: &SessionPlan,
    policy: RetryPolicy,
    shutdown: watch::Receiver<bool>,
    service: Option<ConnectionService>,
    profile: Option<Profile>,
) -> Result<()> {
    let svc_outer = service.clone();
    let status = plan.host.status.clone();
    let result = run_with_retry(policy, shutdown.clone(), service, |n| {
        let svc = svc_outer.clone();
        let profile = profile.clone();
        let shutdown = shutdown.clone();
        let status = status.clone();
        async move {
            if let Some(st) = &status {
                st.connecting(n);
            }
            if let (Some(s), Some(p)) = (&svc, &profile) {
                s.set_state(ConnectionState::Connecting {
                    profile: p.clone(),
                    attempt: n,
                });
            }
            let svc2 = svc.clone();
            let profile2 = profile.clone();
            let connected = async move {
                if let (Some(s), Some(p)) = (&svc2, &profile2) {
                    s.set_state(ConnectionState::Connected {
                        profile: p.clone(),
                        started_at: Instant::now(),
                    });
                }
                wait_shutdown(shutdown).await
            };
            let r = run_session(plan, svc, connected).await;
            if let (Some(st), Err(e)) = (&status, &r) {
                st.failed(&format!("{:#}", e));
            }
            r
        }
    })
    .await;
    if let Some(st) = &status {
        match &result {
            Ok(()) => st.stopped(None),
            Err(e) => st.stopped(Some(&format!("{:#}", e))),
        }
    }
    result
}

// ---------------------------------------------------------------------------
// Profile commands
// ---------------------------------------------------------------------------

/// Parse a CLI connection type.
pub fn parse_connection_type(s: &str) -> Result<ConnectionType> {
    match s.to_lowercase().as_str() {
        "usb" => Ok(ConnectionType::Usb),
        "wifi" => Ok(ConnectionType::Wifi),
        "bluetooth" | "bt" => Ok(ConnectionType::Bluetooth),
        _ => bail!(
            "Invalid connection type '{}'. Must be: usb, wifi, or bluetooth",
            s
        ),
    }
}

/// Load the config at `path`, or defaults if the file doesn't exist yet.
pub fn load_config_at(path: &Path) -> Result<Config> {
    if path.exists() {
        Config::load(path)
    } else {
        Ok(Config::default())
    }
}

/// Create or update a profile in the config file at `path`.
///
/// Updating an existing profile keeps its filter rules (they can't be set
/// from the command line, and the old code silently reset them to the
/// default on every save). WiFi profiles need a host and Bluetooth profiles
/// an address; that used to be accepted and only fail at connect time.
#[allow(clippy::too_many_arguments)]
pub fn save_profile_at(
    path: &Path,
    name: &str,
    conn_type: &str,
    host: Option<String>,
    port: Option<u16>,
    address: Option<String>,
    description: Option<String>,
) -> Result<()> {
    if name.trim().is_empty() {
        bail!("Profile name must not be empty");
    }
    let connection_type = parse_connection_type(conn_type)?;
    match connection_type {
        ConnectionType::Wifi if host.is_none() => bail!("WiFi profiles need --host"),
        ConnectionType::Bluetooth if address.is_none() => {
            bail!("Bluetooth profiles need --address")
        }
        _ => {}
    }
    let mut config = load_config_at(path)?;
    // What the command line cannot set stays as it was: filter rules and the token.
    let (filter, token) = config
        .get_profile(name)
        .map(|p| (p.filter.clone(), p.token.clone()))
        .unwrap_or_default();
    config.upsert_profile(Profile {
        name: name.to_string(),
        connection_type,
        description,
        port,
        host,
        address,
        token,
        filter,
    });
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    config.save(path)
}

/// Delete a profile; errors if it doesn't exist.
pub fn delete_profile_at(path: &Path, name: &str) -> Result<()> {
    let mut config = load_config_at(path)?;
    if !config.remove_profile(name) {
        bail!("Profile '{}' not found in {}", name, path.display());
    }
    config.save(path)
}

/// What `etphonehome filter-check` prints, and its exit code.
pub struct FilterReport {
    pub text: String,
    pub json: serde_json::Value,
    /// 0 every checked filter is usable (or off), 1 a filter is unusable,
    /// 2 no such phone or the config can't be read.
    pub code: i32,
}

/// Read-only: check the saved traffic filter of `name` (or of every saved
/// phone) with the same `FilterConfig::wire_problem` that `connect` runs.
/// It opens no connection and never prints a pairing token: the report holds
/// profile names, rule counts and messages only, and a config that does not
/// parse is reported by line number, not by quoting the file.
pub fn filter_check_at(path: &Path, name: Option<&str>) -> FilterReport {
    use serde_json::json;
    use std::fmt::Write;
    let fail = |error: String| FilterReport {
        text: format!("{error}\n"),
        json: json!({"ok": false, "config": path.display().to_string(), "error": error, "profiles": []}),
        code: 2,
    };
    let config = if path.exists() {
        let content = match std::fs::read_to_string(path) {
            Ok(c) => c,
            Err(e) => return fail(format!("can't read {}: {}", path.display(), e.kind())),
        };
        match toml::from_str::<Config>(&content) {
            Ok(c) => c,
            Err(e) => {
                // toml's own message can quote the bad value, and the bad
                // value may be a token: report the line and its key only.
                let at = e
                    .span()
                    .map(|s| content[..s.start.min(content.len())].matches('\n').count());
                let key = at
                    .and_then(|l| content.lines().nth(l))
                    .and_then(|l| l.split_once('='))
                    .map(|(k, _)| k.trim())
                    .filter(|k| {
                        !k.is_empty()
                            && k.len() <= 40
                            && k.chars().all(|c| {
                                c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.'
                            })
                    });
                return fail(format!(
                    "{} is not a valid config{}{}",
                    path.display(),
                    at.map(|l| format!(" (line {}", l + 1)).unwrap_or_default(),
                    match (at, key) {
                        (Some(_), Some(k)) => format!(", {k})"),
                        (Some(_), None) => ")".to_string(),
                        _ => String::new(),
                    }
                ));
            }
        }
    } else {
        Config::default()
    };
    let chosen: Vec<&Profile> = match name {
        Some(n) => match config.get_profile(n) {
            Some(p) => vec![p],
            None => {
                return fail(format!(
                    "Profile '{n}' not found in {} (see `etphonehome list-profiles`)",
                    path.display()
                ))
            }
        },
        None => config.profiles.iter().collect(),
    };
    let mut text = String::new();
    let mut profiles = Vec::new();
    let mut code = 0;
    for p in &chosen {
        let c = p.filter.check();
        let rules = format!("{} rule(s), {} on", c.rules, c.rules_enabled);
        let size = format!("{} of {} bytes", c.wire_bytes, c.max_wire_bytes);
        let _ = match (&c.problem, c.state) {
            (Some(why), state) => {
                code = 1;
                writeln!(text, "{}: UNUSABLE ({state}, {}): {why}", p.name, c.mode)
            }
            (None, "active") => writeln!(
                text,
                "{}: active, {} mode, {rules}, {size}: ok",
                p.name, c.mode
            ),
            (None, _) => writeln!(
                text,
                "{}: disabled, {rules}; nothing is blocked (set enabled = true to use it)",
                p.name
            ),
        };
        profiles.push(json!({
            "name": p.name,
            "connection": format!("{:?}", p.connection_type).to_lowercase(),
            "usable": c.usable(),
            "filter": c,
        }));
    }
    if chosen.is_empty() {
        let _ = writeln!(text, "No saved phones in {}", path.display());
    }
    FilterReport {
        text,
        json: json!({"ok": code == 0, "config": path.display().to_string(), "error": null, "profiles": profiles}),
        code,
    }
}

/// Human-readable profile listing (printed to stdout by the CLIs).
pub fn format_profiles(config: &Config) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    if config.profiles.is_empty() {
        out.push_str("No saved profiles found.\n");
        out.push_str(
            "Create one with: etphonehome save-profile <name> --type <usb|wifi|bluetooth> ...\n",
        );
        return out;
    }
    out.push_str("Saved connection profiles:\n\n");
    for p in &config.profiles {
        let kind = match p.connection_type {
            ConnectionType::Usb => "USB",
            ConnectionType::Wifi => "WiFi",
            ConnectionType::Bluetooth => "Bluetooth",
        };
        let _ = writeln!(out, "  {} ({})", p.name, kind);
        let _ = writeln!(
            out,
            "    {}",
            p.description.as_deref().unwrap_or("No description")
        );
        match p.connection_type {
            ConnectionType::Usb => {
                let _ = writeln!(out, "    Port: {}", p.port.unwrap_or(DEFAULT_PORT));
            }
            ConnectionType::Wifi => {
                if let Some(h) = &p.host {
                    let _ = writeln!(out, "    Host: {}:{}", h, p.port.unwrap_or(DEFAULT_PORT));
                }
            }
            ConnectionType::Bluetooth => {
                if let Some(a) = &p.address {
                    let _ = writeln!(out, "    Address: {}", a);
                }
            }
        }
        if p.filter.enabled {
            let _ = writeln!(
                out,
                "    Filter: {:?} mode, {} rule(s)",
                p.filter.mode,
                p.filter.rules.len()
            );
        }
        // The same check `plan_for_profile` runs at connect time: say so here,
        // where the user is looking at the profile, not only after a connect
        // attempt fails.
        if let Some(problem) = p.filter.wire_problem() {
            let _ = writeln!(
                out,
                "    WARNING: connect will refuse this profile: {}",
                problem
            );
        }
        out.push('\n');
    }
    out.push_str("Connect with: sudo etphonehome connect <profile-name>\n");
    out
}

#[cfg(test)]
mod ipv6_route_tests {
    use super::*;

    #[test]
    fn windows_ipv6_gets_ula_address_and_two_onlink_half_routes() {
        let cmds: Vec<String> = windows_ipv6_commands("etphcli")
            .iter()
            .map(|c| c.join(" "))
            .collect();
        assert_eq!(
            cmds,
            vec![
                "interface ipv6 add address interface=etphcli address=fd65:7470:6800::1/64 store=active",
                "interface ipv6 add route prefix=::/1 interface=etphcli metric=1 store=active",
                "interface ipv6 add route prefix=8000::/1 interface=etphcli metric=1 store=active",
            ]
        );
    }

    #[test]
    fn ipv6_link_gets_ula_address_and_default_route_via_phone() {
        let cmds = ipv6_route_commands("etph0");
        assert_eq!(cmds.len(), 2);
        assert_eq!(
            cmds[0].join(" "),
            "-6 addr add fd65:7470:6800::1/64 dev etph0 nodad"
        );
        assert_eq!(
            cmds[1].join(" "),
            "-6 route add default via fd65:7470:6800::2 dev etph0 metric 100"
        );
    }

    #[test]
    fn bsd_ipv6_gets_ula_address_and_two_interface_bound_half_routes() {
        let cmds = bsd_ipv6_commands("utun5");
        let lines: Vec<String> = cmds
            .iter()
            .map(|(p, a)| format!("{} {}", p, a.join(" ")))
            .collect();
        assert_eq!(
            lines,
            [
                "ifconfig utun5 inet6 fd65:7470:6800::1 prefixlen 64 alias",
                "route -n add -inet6 ::/1 -interface utun5",
                "route -n add -inet6 8000::/1 -interface utun5",
            ]
        );
    }

    #[test]
    fn ipv6_link_addresses_are_valid_and_on_one_subnet() {
        let a: std::net::Ipv6Addr = TUN_ADDRESS6.parse().unwrap();
        let p: std::net::Ipv6Addr = TUN_PEER6.parse().unwrap();
        assert_eq!(a.segments()[..4], p.segments()[..4]);
        assert_ne!(a, p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "etph-runner-{}-{}-{}",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d.join("sub").join("config.toml")
    }

    #[test]
    fn discovered_phones_as_json() {
        let j = discovered_json(&[DiscoveredDevice {
            name: "ET Phone Home._etphonehome._tcp.local.".into(),
            hostname: "pixel.local.".into(),
            addresses: vec!["192.168.8.153".parse().unwrap()],
            port: 8888,
        }]);
        let v: serde_json::Value = serde_json::from_str(&j).unwrap();
        assert_eq!(v[0]["addresses"][0], "192.168.8.153");
        assert_eq!(v[0]["port"], 8888);
        assert_eq!(discovered_json(&[]), "[]");
    }

    #[test]
    fn adb_forward_targets_one_phone_when_asked() {
        assert_eq!(
            adb_forward_args(8888, None),
            vec!["forward", "tcp:8888", "tcp:8888"]
        );
        assert_eq!(
            adb_forward_args(9000, Some(" R5CR70PMMQR ")),
            vec!["-s", "R5CR70PMMQR", "forward", "tcp:9000", "tcp:9000"]
        );
        assert_eq!(
            adb_forward_args(8888, Some("")),
            vec!["forward", "tcp:8888", "tcp:8888"]
        );
    }

    #[test]
    fn transport_names_for_status_and_hooks() {
        let opts = ConnectOptions {
            addr: "127.0.0.1:8888".parse().unwrap(),
            capabilities: capabilities::USB,
            token: None,
            tls: false,
            timeout: Duration::from_secs(1),
        };
        let usb = Target::Tcp {
            opts: opts.clone(),
            adb_port: Some(8888),
        };
        let wifi = Target::Tcp {
            opts,
            adb_port: None,
        };
        assert_eq!(transport_name(&usb), "usb");
        assert_eq!(transport_name(&wifi), "wifi");
        assert_eq!(target_label(&wifi), "127.0.0.1:8888");
        let bt = Target::Bluetooth {
            address: "Pixel".into(),
            token: None,
        };
        assert_eq!(transport_name(&bt), "bluetooth");
        assert_eq!(target_label(&bt), "Pixel");
    }

    #[test]
    fn bluetooth_name_picks_the_single_paired_match() {
        let paired = vec!["\"Galaxy\" (EC:7C:B6:77:D4:8F)".to_string()];
        assert_eq!(pick_bluetooth_device("Galaxy", &[7u8], &paired).unwrap(), 7);
    }

    #[test]
    fn bluetooth_name_without_match_lists_the_paired_devices() {
        let paired = vec!["\"Pixel\" (AA:BB:CC:DD:EE:FF)".to_string()];
        let e = pick_bluetooth_device::<u8>("Galaxy", &[], &paired)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("No paired Bluetooth device is called \"Galaxy\""),
            "{e}"
        );
        assert!(
            e.contains("Pixel") && e.contains("AA:BB:CC:DD:EE:FF"),
            "{e}"
        );
        let e = pick_bluetooth_device::<u8>("Galaxy", &[], &[])
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("no device is paired at all") && e.contains("bluetoothctl"),
            "{e}"
        );
    }

    #[test]
    fn bluetooth_name_matching_two_devices_asks_for_the_address() {
        let e = pick_bluetooth_device("Galaxy", &[1u8, 2u8], &[])
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("Several paired Bluetooth devices") && e.contains("1, 2"),
            "{e}"
        );
    }

    #[test]
    fn bluetooth_service_uuid_matches_the_app() {
        let kt = include_str!(
            "../../../android/app/src/main/java/com/etphonehome/service/TetherService.kt"
        );
        assert!(
            kt.contains(&format!("UUID.fromString(\"{BLUETOOTH_SERVICE_UUID}\")")),
            "the app must listen on the UUID the desktop connects to"
        );
    }

    #[test]
    fn parse_wlan_ip_extracts_first_non_loopback_ipv4() {
        let out = "32: wlan0: <BROADCAST,MULTICAST,UP,LOWER_UP> mtu 1500\n    \
                   link/ether 02:00:00:00:00:00 brd ff:ff:ff:ff:ff:ff\n    \
                   inet 192.168.1.100/24 brd 192.168.1.255 scope global wlan0\n    \
                   inet6 fe80::1/64 scope link\n";
        assert_eq!(parse_wlan_ip(out).as_deref(), Some("192.168.1.100"));
        assert_eq!(parse_wlan_ip("    inet 127.0.0.1/8 scope host lo\n"), None);
        assert_eq!(parse_wlan_ip("Device \"wlan0\" does not exist.\n"), None);
    }

    #[test]
    fn connection_types_parse_case_insensitively() {
        assert_eq!(parse_connection_type("USB").unwrap(), ConnectionType::Usb);
        assert_eq!(parse_connection_type("WiFi").unwrap(), ConnectionType::Wifi);
        assert_eq!(
            parse_connection_type("bt").unwrap(),
            ConnectionType::Bluetooth
        );
        assert!(parse_connection_type("serial").is_err());
    }

    #[test]
    fn save_list_update_delete_profile_roundtrip() {
        let path = tmp("profiles");
        save_profile_at(
            &path,
            "home",
            "wifi",
            Some("192.168.1.50".into()),
            Some(9000),
            None,
            Some("Home".into()),
        )
        .unwrap();
        save_profile_at(&path, "cable", "usb", None, None, None, None).unwrap();

        // Give "home" a filter rule as the GUI would, then update it from the
        // CLI: the rule must survive.
        let mut cfg = Config::load(&path).unwrap();
        cfg.profiles[0].filter.enabled = true;
        cfg.save(&path).unwrap();
        save_profile_at(
            &path,
            "home",
            "wifi",
            Some("192.168.1.51".into()),
            None,
            None,
            None,
        )
        .unwrap();
        let cfg = Config::load(&path).unwrap();
        assert_eq!(cfg.profiles.len(), 2);
        let home = cfg.get_profile("home").unwrap();
        assert_eq!(home.host.as_deref(), Some("192.168.1.51"));
        assert!(home.filter.enabled, "CLI update wiped the filter config");

        let listing = format_profiles(&cfg);
        assert!(listing.contains("home (WiFi)"), "{}", listing);
        assert!(listing.contains("Host: 192.168.1.51:8888"), "{}", listing);
        assert!(listing.contains("cable (USB)"), "{}", listing);
        assert!(listing.contains("Filter: Blacklist mode"), "{}", listing);

        delete_profile_at(&path, "home").unwrap();
        assert!(delete_profile_at(&path, "home").is_err());
        let cfg = Config::load(&path).unwrap();
        assert_eq!(cfg.list_profiles(), vec!["cable".to_string()]);
    }

    #[test]
    fn save_profile_validates_required_fields() {
        let path = tmp("validate");
        assert!(save_profile_at(&path, "w", "wifi", None, None, None, None).is_err());
        assert!(save_profile_at(&path, "b", "bluetooth", None, None, None, None).is_err());
        assert!(save_profile_at(&path, "x", "carrier-pigeon", None, None, None, None).is_err());
        assert!(save_profile_at(&path, " ", "usb", None, None, None, None).is_err());
        assert!(!path.exists(), "nothing should have been written");
        // ...and with the field present they save (a Bluetooth phone may be
        // named instead of addressed).
        save_profile_at(
            &path,
            "b",
            "bluetooth",
            None,
            None,
            Some("Galaxy Note20".into()),
            None,
        )
        .expect("bluetooth profile with an address/name saves");
        save_profile_at(
            &path,
            "w",
            "wifi",
            Some("192.168.1.9".into()),
            None,
            None,
            None,
        )
        .expect("wifi profile with a host saves");
        let names = load_config_at(&path).unwrap().list_profiles();
        assert!(
            names.contains(&"b".to_string()) && names.contains(&"w".to_string()),
            "{names:?}"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn profile_list_warns_about_a_filter_that_connect_will_refuse() {
        use crate::filter::{FilterAction, FilterRule};
        let mut cfg = Config::default();
        cfg.profiles.push(Profile {
            name: "typo".into(),
            connection_type: ConnectionType::Usb,
            host: None,
            port: None,
            address: None,
            description: None,
            token: None,
            filter: FilterConfig::default(),
        });
        cfg.profiles[0].filter.enabled = true;
        cfg.profiles[0].filter.rules.push(FilterRule {
            id: "lan".into(),
            enabled: true,
            action: FilterAction::Block,
            protocol: None,
            dest_ip: Some("10.0.0.0/24/8".into()),
            dest_port: None,
            source_ip: None,
            source_port: None,
            description: None,
        });
        let listing = format_profiles(&cfg);
        assert!(
            listing.contains("WARNING: connect will refuse this profile: filter rule 0"),
            "{}",
            listing
        );
        assert!(listing.contains("\"lan\""), "{}", listing);
        // The warning matches connect's own refusal.
        let why = cfg.profiles[0].filter.wire_problem().unwrap();
        assert!(listing.contains(&why), "{}", listing);

        // Fixed, disabled rule, or disabled filter: no warning.
        cfg.profiles[0].filter.rules[0].dest_ip = Some("10.0.0.0/8".into());
        assert!(!format_profiles(&cfg).contains("WARNING"));
        cfg.profiles[0].filter.rules[0].dest_ip = Some("10.0.0.0/24/8".into());
        cfg.profiles[0].filter.rules[0].enabled = false;
        assert!(!format_profiles(&cfg).contains("WARNING"));
        cfg.profiles[0].filter.rules[0].enabled = true;
        cfg.profiles[0].filter.enabled = false;
        assert!(!format_profiles(&cfg).contains("WARNING"));
    }

    #[test]
    fn empty_profile_list_explains_how_to_create_one() {
        let s = format_profiles(&Config::default());
        assert!(s.contains("No saved profiles"));
        assert!(s.contains("--type"));
    }

    #[tokio::test]
    async fn plan_for_profile_picks_token_tls_and_port() {
        let mut cfg = Config::default();
        cfg.auth.wifi_token = "wtok".into();
        cfg.auth.bluetooth_token = "btok".into();
        cfg.auth.tls_enabled = true;
        let wifi = Profile {
            name: "w".into(),
            connection_type: ConnectionType::Wifi,
            description: None,
            port: Some(9999),
            host: Some("10.1.2.3".into()),
            address: None,
            token: None,
            filter: FilterConfig::default(),
        };
        let plan = plan_for_profile(&cfg, &wifi, "tun7").await.unwrap();
        assert_eq!(plan.tun_name, "tun7");
        match plan.target {
            Target::Tcp { opts, adb_port } => {
                assert_eq!(opts.addr, "10.1.2.3:9999".parse().unwrap());
                assert_eq!(opts.token.as_deref(), Some("wtok"));
                assert!(opts.tls);
                assert_eq!(opts.capabilities, capabilities::WIFI);
                assert_eq!(adb_port, None);
            }
            t => panic!("{:?}", t),
        }

        let usb = Profile {
            connection_type: ConnectionType::Usb,
            host: None,
            port: None,
            ..wifi.clone()
        };
        match plan_for_profile(&cfg, &usb, "etph0").await.unwrap().target {
            Target::Tcp { opts, adb_port } => {
                assert_eq!(opts.addr, "127.0.0.1:8888".parse().unwrap());
                assert_eq!(opts.token, None, "USB never sends a token");
                assert!(!opts.tls);
                assert_eq!(adb_port, Some(8888));
            }
            t => panic!("{:?}", t),
        }

        let bt = Profile {
            connection_type: ConnectionType::Bluetooth,
            address: Some("AA:BB:CC:DD:EE:FF".into()),
            ..wifi.clone()
        };
        match plan_for_profile(&cfg, &bt, "etph0").await.unwrap().target {
            Target::Bluetooth { address, token } => {
                assert_eq!(address, "AA:BB:CC:DD:EE:FF");
                assert_eq!(token.as_deref(), Some("btok"));
            }
            t => panic!("{:?}", t),
        }

        let no_host = Profile {
            host: None,
            ..wifi.clone()
        };
        assert!(plan_for_profile(&cfg, &no_host, "etph0").await.is_err());

        // A filter the phone can't take is refused before connecting, rather
        // than ending every session as soon as it starts.
        let mut big_filter = wifi.clone();
        big_filter.filter.enabled = true;
        big_filter.filter.rules = (0..=crate::filter::MAX_WIRE_RULES)
            .map(|i| crate::filter::FilterRule {
                id: format!("r{}", i),
                enabled: true,
                action: crate::filter::FilterAction::Block,
                protocol: None,
                dest_ip: Some("10.0.0.1".into()),
                dest_port: None,
                source_ip: None,
                source_port: None,
                description: None,
            })
            .collect();
        let err = plan_for_profile(&cfg, &big_filter, "etph0")
            .await
            .expect_err("1025 rules is more than the phone takes");
        let msg = format!("{:#}", err);
        assert!(msg.contains("Profile 'w'"), "{}", msg);
        assert!(msg.contains("at most 1024"), "{}", msg);
    }

    #[tokio::test]
    async fn resolve_addr_accepts_ips_and_hostnames() {
        assert_eq!(
            resolve_addr("192.168.4.4", 8888).await.unwrap(),
            "192.168.4.4:8888".parse().unwrap()
        );
        let a = resolve_addr("localhost", 1234).await.unwrap();
        assert!(a.ip().is_loopback());
        assert_eq!(a.port(), 1234);
        // Trailing dot = absolute name, so the resolver skips the resolv.conf
        // search list. Without it, a CI host with `search redweek.com` (whose
        // zone has a wildcard record) resolved `no-such-host.invalid` as
        // `no-such-host.invalid.redweek.com` and this assertion failed.
        // RFC 6761 guarantees `.invalid.` itself never resolves.
        assert!(resolve_addr("no-such-host.invalid.", 1).await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn retry_backs_off_and_respects_max_retries() {
        let calls = Arc::new(AtomicU32::new(0));
        let (_tx, rx) = shutdown_channel();
        let c = Arc::clone(&calls);
        let start = tokio::time::Instant::now();
        let r = run_with_retry(
            RetryPolicy {
                reconnect: true,
                max_retries: 4,
            },
            rx,
            None,
            move |_| {
                let c = Arc::clone(&c);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    Err::<SessionEnd, _>(anyhow::anyhow!("refused"))
                }
            },
        )
        .await;
        assert_eq!(calls.load(Ordering::SeqCst), 4);
        let err = format!("{:#}", r.unwrap_err());
        assert!(err.contains("giving up after 4"), "{}", err);
        // Backoff 1 + 2 + 4 seconds between the four attempts.
        assert_eq!(start.elapsed().as_secs(), 7);
    }

    /// A version mismatch or a rejected token cannot be fixed by retrying:
    /// the client must stop with the reason, not loop forever.
    #[tokio::test(start_paused = true)]
    async fn permanent_errors_are_not_retried() {
        use crate::protocol::{ErrorCode, ProtocolError};
        let errors: Vec<fn() -> anyhow::Error> = vec![
            || {
                anyhow::Error::new(ProtocolError::VersionMismatch {
                    local_major: 1,
                    peer_major: 2,
                    peer_version: 0x0200,
                })
                .context("handshake with Android device failed")
            },
            || {
                anyhow::Error::new(ProtocolError::PeerError {
                    code: ErrorCode::AuthFailed,
                    message: "Authentication failed: invalid token".into(),
                })
                .context("handshake with Android device failed")
            },
            || {
                anyhow::Error::new(ProtocolError::PeerError {
                    code: ErrorCode::ProtocolVersion,
                    message: "Protocol version mismatch".into(),
                })
            },
        ];
        for make in errors {
            let calls = Arc::new(AtomicU32::new(0));
            let (_tx, rx) = shutdown_channel();
            let c = Arc::clone(&calls);
            let r = run_with_retry(
                RetryPolicy {
                    reconnect: true,
                    max_retries: 0,
                },
                rx,
                None,
                move |_| {
                    let c = Arc::clone(&c);
                    async move {
                        c.fetch_add(1, Ordering::SeqCst);
                        Err::<SessionEnd, _>(make())
                    }
                },
            )
            .await;
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert!(r.is_err());
        }
        // Transient failures stay retryable.
        assert!(!is_permanent(&anyhow::anyhow!("connection refused")));
        assert!(!is_permanent(&anyhow::Error::new(
            ProtocolError::PeerError {
                code: ErrorCode::InternalError,
                message: "busy".into(),
            }
        )));
    }

    /// The retry budget counts failures since the last session that came
    /// up, not attempts over the client's lifetime, and the backoff starts
    /// again at 1 s after a session.
    #[tokio::test(start_paused = true)]
    async fn retry_budget_resets_after_a_session_came_up() {
        let calls = Arc::new(AtomicU32::new(0));
        let (_tx, rx) = shutdown_channel();
        let c = Arc::clone(&calls);
        let start = tokio::time::Instant::now();
        let r = run_with_retry(
            RetryPolicy {
                reconnect: true,
                max_retries: 2,
            },
            rx,
            None,
            move |n| {
                let c = Arc::clone(&c);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    match n {
                        // fail, session, fail, session, fail, fail -> give up
                        2 | 4 => Ok(SessionEnd::TransportClosed("wifi blip".into())),
                        _ => Err::<SessionEnd, _>(anyhow::anyhow!("refused")),
                    }
                }
            },
        )
        .await;
        assert_eq!(calls.load(Ordering::SeqCst), 6);
        assert!(r.is_err());
        // Delays: 1 (fail) + 1 (session) + 1 (fail) + 1 (session) + 1 (fail).
        assert_eq!(start.elapsed().as_secs(), 5);
    }

    #[tokio::test(start_paused = true)]
    async fn no_reconnect_means_single_attempt() {
        let calls = Arc::new(AtomicU32::new(0));
        let (_tx, rx) = shutdown_channel();
        let c = Arc::clone(&calls);
        let r = run_with_retry(
            RetryPolicy {
                reconnect: false,
                max_retries: 0,
            },
            rx,
            None,
            move |_| {
                let c = Arc::clone(&c);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    Ok(SessionEnd::TransportClosed("lost".into()))
                }
            },
        )
        .await;
        assert!(r.is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn reconnects_after_drop_then_stops_on_cancel() {
        let calls = Arc::new(AtomicU32::new(0));
        let (_tx, rx) = shutdown_channel();
        let c = Arc::clone(&calls);
        let svc = ConnectionService::new();
        let r = run_with_retry(
            RetryPolicy {
                reconnect: true,
                max_retries: 0,
            },
            rx,
            Some(svc.clone()),
            move |n| {
                let c = Arc::clone(&c);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    if n < 3 {
                        Ok(SessionEnd::PeerDisconnected("phone stopped".into()))
                    } else {
                        Ok(SessionEnd::Cancelled)
                    }
                }
            },
        )
        .await;
        assert!(r.is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert!(matches!(svc.state(), ConnectionState::Disconnected));
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_during_backoff_stops_retrying() {
        let calls = Arc::new(AtomicU32::new(0));
        let (tx, rx) = shutdown_channel();
        let c = Arc::clone(&calls);
        let task = tokio::spawn(run_with_retry(
            RetryPolicy {
                reconnect: true,
                max_retries: 0,
            },
            rx,
            None,
            move |_| {
                let c = Arc::clone(&c);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    Err::<SessionEnd, _>(anyhow::anyhow!("refused"))
                }
            },
        ));
        tokio::time::sleep(Duration::from_millis(1500)).await;
        tx.send(true).unwrap();
        assert!(task.await.unwrap().is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    /// Ctrl-C while connected must let the session finish (it sends
    /// Disconnect to the phone) rather than dropping it mid-flight. This
    /// raced before: the retry loop and the session both watched the signal
    /// and the loop sometimes won, so the phone only saw the socket close.
    #[tokio::test(start_paused = true)]
    async fn shutdown_lets_running_session_finish_cleanly() {
        let finished = Arc::new(AtomicU32::new(0));
        let (tx, rx) = shutdown_channel();
        let f = Arc::clone(&finished);
        let rx2 = rx.clone();
        let task = tokio::spawn(run_with_retry(
            RetryPolicy {
                reconnect: true,
                max_retries: 0,
            },
            rx,
            None,
            move |_| {
                let f = Arc::clone(&f);
                let rx = rx2.clone();
                async move {
                    wait_shutdown(rx).await;
                    // e.g. sending Disconnect and flushing
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    f.fetch_add(1, Ordering::SeqCst);
                    Ok(SessionEnd::TransportClosed("closed after goodbye".into()))
                }
            },
        ));
        tokio::time::sleep(Duration::from_secs(1)).await;
        tx.send(true).unwrap();
        assert!(task.await.unwrap().is_ok());
        assert_eq!(finished.load(Ordering::SeqCst), 1, "session was cut off");
    }

    #[tokio::test(start_paused = true)]
    async fn final_failure_is_reported_to_connection_service() {
        let (_tx, rx) = shutdown_channel();
        let svc = ConnectionService::new();
        let r = run_with_retry(
            RetryPolicy {
                reconnect: false,
                max_retries: 0,
            },
            rx,
            Some(svc.clone()),
            |_| async { Err::<SessionEnd, _>(anyhow::anyhow!("no route to phone")) },
        )
        .await;
        assert!(r.is_err());
        match svc.state() {
            ConnectionState::Error { message } => assert!(message.contains("no route")),
            s => panic!("{:?}", s),
        }
    }

    /// The Android app registers `_etphonehome._tcp` via NsdManager; stand
    /// in for it with a real mDNS responder and check discovery finds it.
    #[tokio::test]
    async fn mdns_discovery_finds_advertised_service() {
        let responder = mdns_sd::ServiceDaemon::new().unwrap();
        // A routable local address (mDNS isn't sent over loopback). No
        // packet is sent by this connect; it only selects the interface.
        let probe = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        probe.connect("192.0.2.1:9").unwrap();
        let ip = probe.local_addr().unwrap().ip().to_string();
        let host = format!("etph-test-{}.local.", std::process::id());
        let info = mdns_sd::ServiceInfo::new(
            MDNS_SERVICE_TYPE,
            &format!("ET Phone Home {}", std::process::id()),
            &host,
            ip.as_str(),
            8888,
            None::<std::collections::HashMap<String, String>>,
        )
        .unwrap();
        responder.register(info).unwrap();
        let found = discover_mdns(Duration::from_secs(5)).await.unwrap();
        let _ = responder.shutdown();
        let me = found
            .iter()
            .find(|d| d.name.contains(&std::process::id().to_string()))
            .unwrap_or_else(|| panic!("advertised service not discovered: {:?}", found));
        assert_eq!(me.port, 8888);
        assert!(!me.addresses.is_empty());
    }

    #[test]
    fn pro_required_is_recognised_and_retried_slowly_not_given_up() {
        use crate::protocol::{ErrorCode, ProtocolError};
        let e = anyhow::Error::new(ProtocolError::PeerError {
            code: ErrorCode::ProRequired,
            message: "Pro required on the phone: routers are part of ETPH Pro.".into(),
        })
        .context("handshake with Android device failed");
        assert_eq!(
            pro_required(&e).as_deref(),
            Some("Pro required on the phone: routers are part of ETPH Pro.")
        );
        assert!(!is_permanent(&e));
        // An older phone build's text with another code is still recognised.
        let old = anyhow::Error::new(ProtocolError::PeerError {
            code: ErrorCode::InternalError,
            message: "Pro required on the phone: x".into(),
        });
        assert!(pro_required(&old).is_some());
        assert!(pro_required(&anyhow::anyhow!("connection refused")).is_none());
    }

    #[tokio::test]
    async fn pro_required_keeps_retrying_with_the_slowest_backoff() {
        use crate::protocol::{ErrorCode, ProtocolError};
        tokio::time::pause();
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let a = attempts.clone();
        let r = run_with_retry(
            RetryPolicy {
                reconnect: true,
                max_retries: 3,
            },
            rx,
            None,
            move |_| {
                let a = a.clone();
                async move {
                    a.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Err::<SessionEnd, _>(anyhow::Error::new(ProtocolError::PeerError {
                        code: ErrorCode::ProRequired,
                        message:
                            "Pro required on the phone: the free version works with one computer"
                                .into(),
                    }))
                }
            },
        )
        .await;
        assert!(r.is_err());
        // 3 attempts within the budget (not one and give up as for a wrong token).
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[test]
    fn auto_start_asks_the_phone_through_adb_shell() {
        assert_eq!(
            adb_auto_start_args(Some("R5CR70")),
            vec![
                "-s",
                "R5CR70",
                "shell",
                "am",
                "start",
                "-n",
                "solutions.errant.etph/com.etphonehome.AutoStartActivity"
            ]
        );
        assert_eq!(adb_auto_start_args(None)[0], "shell");
        let eof = anyhow::Error::new(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "early eof",
        ))
        .context("handshake with Android device failed");
        assert!(nothing_listening(&eof));
        assert!(!nothing_listening(&anyhow::anyhow!("timed out")));
    }

    // ---- USB decisions over a fake sysfs -------------------------------

    /// A throwaway /sys/bus/usb/devices: phones (MTP, optionally adb), a
    /// phone already in accessory mode, a USB stick. Bus 99 so no device
    /// node exists for any of them.
    #[cfg(target_os = "linux")]
    struct FakeSysfs(std::path::PathBuf);

    #[cfg(target_os = "linux")]
    impl FakeSysfs {
        fn new(tag: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("etph-runner-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            FakeSysfs(root)
        }
        fn put(&self, rel: &str, v: &str) {
            let p = self.0.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, format!("{v}\n")).unwrap();
        }
        fn device(&self, port: &str, vid: &str, pid: &str, serial: &str, devnum: &str) {
            for (k, v) in [
                ("idVendor", vid),
                ("idProduct", pid),
                ("bDeviceClass", "00"),
                ("busnum", "99"),
                ("devnum", devnum),
                ("manufacturer", "SAMSUNG"),
                ("product", "SAMSUNG_Android"),
                ("serial", serial),
            ] {
                self.put(&format!("{port}/{k}"), v);
            }
        }
        fn iface(&self, name: &str, class: &str, sub: &str, proto: &str, num: &str, eps: &[&str]) {
            for (k, v) in [
                ("bInterfaceClass", class),
                ("bInterfaceSubClass", sub),
                ("bInterfaceProtocol", proto),
                ("bInterfaceNumber", num),
            ] {
                self.put(&format!("{name}/{k}"), v);
            }
            for ep in eps {
                self.put(&format!("{name}/ep_{ep}/type"), "Bulk");
                self.put(&format!("{name}/ep_{ep}/bEndpointAddress"), ep);
                self.put(&format!("{name}/ep_{ep}/wMaxPacketSize"), "0200");
            }
        }
        /// A Samsung phone with MTP, plus adb when `adb` (USB debugging on).
        fn phone(&self, port: &str, serial: &str, adb: bool) -> &Self {
            self.device(port, "04e8", "6860", serial, "5");
            self.iface(
                &format!("{port}:1.0"),
                "06",
                "01",
                "01",
                "00",
                &["81", "01"],
            );
            if adb {
                self.iface(
                    &format!("{port}:1.1"),
                    "ff",
                    "42",
                    "01",
                    "01",
                    &["82", "02"],
                );
            }
            self
        }
        /// A phone that already switched to accessory mode (18d1:2d01).
        fn accessory(&self, port: &str, serial: &str) -> &Self {
            self.device(port, "18d1", "2d01", serial, "6");
            self.iface(
                &format!("{port}:1.0"),
                "ff",
                "ff",
                "00",
                "00",
                &["83", "03"],
            );
            self
        }
        fn stick(&self, port: &str) -> &Self {
            self.device(port, "0781", "5567", "STICK", "7");
            self.iface(
                &format!("{port}:1.0"),
                "08",
                "06",
                "50",
                "00",
                &["84", "04"],
            );
            self
        }
    }

    #[cfg(target_os = "linux")]
    impl Drop for FakeSysfs {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn host_with(link: UsbLinkMode) -> HostIntegration {
        HostIntegration {
            usb_link: link,
            ..Default::default()
        }
    }

    /// AUTO_START_ARMED is process-wide: tests that touch it take turns.
    static AUTO_START_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[cfg(target_os = "linux")]
    #[test]
    fn accessory_candidates_switched_phones_first_and_by_serial() {
        let fs = FakeSysfs::new("cands");
        fs.phone("1-1", "AAA", false)
            .accessory("2-1", "BBB")
            .stick("3-1");
        let ports = |serial: Option<&str>| {
            aoa_candidates(&fs.0, serial)
                .into_iter()
                .map(|d| d.port)
                .collect::<Vec<_>>()
        };
        assert_eq!(ports(None), ["2-1", "1-1"]);
        assert_eq!(ports(Some("AAA")), ["1-1"]);
        assert_eq!(ports(Some(" BBB ")), ["2-1"]);
        assert_eq!(ports(Some("")), ["2-1", "1-1"]);
        assert!(ports(Some("ZZZ")).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_phone_is_present_with_usb_debugging_or_for_the_accessory_link() {
        let empty = FakeSysfs::new("present-empty");
        empty.stick("3-1");
        assert!(!usb_phone_present(&empty.0, None, UsbLinkMode::Auto));

        let mtp = FakeSysfs::new("present-mtp");
        mtp.phone("1-1", "AAA", false);
        assert!(usb_phone_present(&mtp.0, None, UsbLinkMode::Auto));
        assert!(usb_phone_present(&mtp.0, None, UsbLinkMode::Aoa));
        assert!(
            !usb_phone_present(&mtp.0, None, UsbLinkMode::Adb),
            "no USB debugging"
        );
        assert!(!usb_phone_present(&mtp.0, Some("other"), UsbLinkMode::Auto));

        let adb = FakeSysfs::new("present-adb");
        adb.phone("1-1", "AAA", true);
        assert!(usb_phone_present(&adb.0, None, UsbLinkMode::Adb));
        assert!(usb_phone_present(&adb.0, Some("AAA"), UsbLinkMode::Adb));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_desktop_takes_the_accessory_link_only_when_it_has_to_and_can() {
        let mtp = FakeSysfs::new("wants-mtp");
        mtp.phone("1-1", "AAA", false);
        let adb = FakeSysfs::new("wants-adb");
        adb.phone("1-1", "AAA", true);
        let none = FakeSysfs::new("wants-none");
        let auto = host_with(UsbLinkMode::Auto);
        assert!(
            wants_accessory_in(&mtp.0, &auto, 0),
            "root, phone without USB debugging"
        );
        assert!(
            !wants_accessory_in(&mtp.0, &auto, 1000),
            "not root: can't open the device"
        );
        assert!(
            !wants_accessory_in(&adb.0, &auto, 0),
            "USB debugging on: the adb tool works"
        );
        assert!(!wants_accessory_in(&none.0, &auto, 0), "nothing plugged in");
        assert!(wants_accessory_in(
            &none.0,
            &host_with(UsbLinkMode::Aoa),
            1000
        ));
        assert!(!wants_accessory_in(&mtp.0, &host_with(UsbLinkMode::Adb), 0));
        // The real check (this process's user) follows the link setting.
        assert!(desktop_wants_accessory(
            &host_with(UsbLinkMode::Aoa),
            &none.0
        ));
        assert!(!desktop_wants_accessory(
            &host_with(UsbLinkMode::Adb),
            &mtp.0
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn accessory_connect_without_a_phone_or_on_a_known_adb_only_port() {
        let _g = AUTO_START_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let none = FakeSysfs::new("aoa-none");
        let no_phone = aoa_connect(&none.0, None, UsbLinkMode::Aoa, &crate::adb::NoObserver);
        assert!(format!("{:#}", no_phone.err().unwrap()).contains("no phone on the USB port"));
        assert!(matches!(
            aoa_connect(&none.0, None, UsbLinkMode::Auto, &crate::adb::NoObserver),
            Ok(AoaOutcome::UseAdb)
        ));

        // A phone with USB debugging whose ETPH didn't answer on the accessory
        // link before: Auto goes straight to ADB, without touching the device.
        let fs = FakeSysfs::new("aoa-adbonly");
        fs.phone("9-9", "AAA", true);
        ADB_ONLY_PORTS.lock().unwrap().push("9-9".to_string());
        assert!(matches!(
            aoa_connect(&fs.0, None, UsbLinkMode::Auto, &crate::adb::NoObserver),
            Ok(AoaOutcome::UseAdb)
        ));
        // Accessory only: it must really try (and here fail: no device node).
        let tried = aoa_connect(&fs.0, None, UsbLinkMode::Aoa, &crate::adb::NoObserver);
        assert!(format!("{:#}", tried.err().unwrap()).contains("cannot open /dev/bus/usb/099/005"));
        ADB_ONLY_PORTS.lock().unwrap().retain(|p| p != "9-9");
        // Not known as ADB-only: Auto tries the accessory link too.
        let auto = aoa_connect(&fs.0, None, UsbLinkMode::Auto, &crate::adb::NoObserver);
        assert!(auto.is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn falling_back_to_adb_needs_usb_debugging_and_auto_mode() {
        assert!(aoa_falls_back(true, UsbLinkMode::Auto));
        assert!(!aoa_falls_back(false, UsbLinkMode::Auto));
        assert!(!aoa_falls_back(true, UsbLinkMode::Aoa));
        assert!(!aoa_falls_back(true, UsbLinkMode::Adb));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_busy_adb_interface_names_the_adb_server() {
        let busy = usb_open_error(
            std::io::Error::from_raw_os_error(libc::EBUSY),
            Path::new("/dev/x"),
        );
        assert!(format!("{busy:#}").contains("in use by another program"));
        let other = usb_open_error(
            std::io::Error::from_raw_os_error(libc::EACCES),
            Path::new("/dev/x"),
        );
        assert!(format!("{other:#}").starts_with("cannot open /dev/x (run as root)"));
    }

    #[test]
    fn accessory_first_unless_adbd_over_tcp_or_adb_only() {
        assert!(tries_accessory_first(&host_with(UsbLinkMode::Auto)));
        assert!(tries_accessory_first(&host_with(UsbLinkMode::Aoa)));
        assert!(!tries_accessory_first(&host_with(UsbLinkMode::Adb)));
        let tcp = HostIntegration {
            adb_tcp: Some("127.0.0.1:5555".into()),
            ..Default::default()
        };
        assert!(!tries_accessory_first(&tcp));
    }

    #[test]
    fn usb_without_the_adb_tool_when_asked_or_needed() {
        let plain = HostIntegration::default();
        assert!(!usb_skips_adb_tool(&plain, || false, || true));
        assert!(
            usb_skips_adb_tool(&plain, || true, || true),
            "phone wants the accessory link"
        );
        assert!(
            usb_skips_adb_tool(&plain, || false, || false),
            "no adb tool installed"
        );
        let native = HostIntegration {
            usb_native: true,
            ..Default::default()
        };
        assert!(usb_skips_adb_tool(
            &native,
            || panic!("not asked"),
            || panic!("not asked")
        ));
        let tcp = HostIntegration {
            adb_tcp: Some("127.0.0.1:5555".into()),
            ..Default::default()
        };
        assert!(usb_skips_adb_tool(
            &tcp,
            || panic!("not asked"),
            || panic!("not asked")
        ));
        assert!(usb_skips_adb_tool(&plain, || true, || panic!("not asked")));
    }

    #[test]
    fn router_auto_target_picks_usb_when_a_phone_is_there() {
        let plain = HostIntegration::default();
        assert!(auto_uses_usb(&plain, || true));
        assert!(!auto_uses_usb(&plain, || false));
        let tcp = HostIntegration {
            adb_tcp: Some("127.0.0.1:5555".into()),
            ..Default::default()
        };
        assert!(auto_uses_usb(&tcp, || panic!("not asked")));
    }

    fn tcp_opts(tls: bool) -> ConnectOptions {
        ConnectOptions {
            addr: "127.0.0.1:8888".parse().unwrap(),
            capabilities: 0,
            token: None,
            tls,
            timeout: Duration::from_secs(1),
        }
    }

    #[test]
    fn what_each_target_is_called_and_whether_it_is_encrypted() {
        let h = HostIntegration::default();
        let usb = Target::Tcp {
            opts: tcp_opts(false),
            adb_port: Some(8888),
        };
        let wifi = Target::Tcp {
            opts: tcp_opts(true),
            adb_port: None,
        };
        let bt = Target::Bluetooth {
            address: "AA".into(),
            token: None,
        };
        let auto = Target::Auto {
            usb_port: 8888,
            wifi: Some(tcp_opts(true)),
        };
        let auto_plain = Target::Auto {
            usb_port: 8888,
            wifi: Some(tcp_opts(false)),
        };
        let auto_usb_only = Target::Auto {
            usb_port: 8888,
            wifi: None,
        };

        assert!(plan_uses_usb(&usb, &h, || panic!("not asked")));
        assert!(!plan_uses_usb(&wifi, &h, || panic!("not asked")));
        assert!(!plan_uses_usb(&bt, &h, || panic!("not asked")));
        assert!(plan_uses_usb(&auto, &h, || true));
        assert!(!plan_uses_usb(&auto, &h, || false));

        assert_eq!(link_facts(&usb, true), (false, "usb"));
        assert_eq!(link_facts(&wifi, false), (true, "wifi"));
        assert_eq!(link_facts(&bt, false), (true, "bluetooth"));
        assert_eq!(link_facts(&auto, true), (false, "usb"), "a cable, not TLS");
        assert_eq!(link_facts(&auto, false), (true, "wifi"));
        assert_eq!(link_facts(&auto_plain, false), (false, "wifi"));
        assert_eq!(link_facts(&auto_usb_only, false), (false, "wifi"));
    }

    #[test]
    fn the_dns_the_phone_announced() {
        let mut h = crate::protocol::HandshakeResponse {
            version: crate::protocol::PROTOCOL_VERSION,
            capabilities: 0,
            ip_address: 0,
            dns: 0,
            device_name: None,
        };
        assert_eq!(announced_dns(&h), None);
        h.dns = u32::from(std::net::Ipv4Addr::new(9, 9, 9, 9));
        assert_eq!(announced_dns(&h), Some(std::net::Ipv4Addr::new(9, 9, 9, 9)));
    }

    #[test]
    fn a_dns_given_with_dash_dash_dns_beats_the_phones() {
        let mut h = crate::protocol::HandshakeResponse {
            version: crate::protocol::PROTOCOL_VERSION,
            capabilities: 0,
            ip_address: 0,
            dns: u32::from(std::net::Ipv4Addr::new(8, 8, 8, 8)),
            device_name: None,
        };
        let mine = std::net::Ipv4Addr::new(1, 1, 1, 1);
        assert_eq!(chosen_dns(&h, Some(mine)), Some(mine));
        assert_eq!(
            chosen_dns(&h, None),
            Some(std::net::Ipv4Addr::new(8, 8, 8, 8))
        );
        // the phone announced nothing: the user's still applies
        h.dns = 0;
        assert_eq!(chosen_dns(&h, Some(mine)), Some(mine));
        assert_eq!(chosen_dns(&h, None), None);
        // 0.0.0.0 is "not set", not a resolver
        assert_eq!(chosen_dns(&h, Some(std::net::Ipv4Addr::UNSPECIFIED)), None);
    }

    #[test]
    fn forwarding_gets_the_plans_filter_and_the_stats_sink() {
        let filter = FilterConfig {
            enabled: true,
            ..Default::default()
        };
        let plan = SessionPlan {
            target: Target::Tcp {
                opts: tcp_opts(false),
                adb_port: None,
            },
            tun_name: "etph0".into(),
            filter,
            host: HostIntegration::default(),
        };
        let o = forward_options(&plan, &Some(ConnectionService::new()));
        assert!(o.filter.enabled);
        assert_eq!(format!("{:?}", o.filter), format!("{:?}", plan.filter));
        assert!(o.service.is_some());
        assert!(forward_options(&plan, &None).service.is_none());
        assert_eq!(o.idle_timeout, ForwardOptions::default().idle_timeout);
    }

    #[test]
    fn usb_link_modes_parse() {
        assert_eq!("".parse::<UsbLinkMode>(), Ok(UsbLinkMode::Auto));
        assert_eq!(" Auto ".parse::<UsbLinkMode>(), Ok(UsbLinkMode::Auto));
        assert_eq!("AOA".parse::<UsbLinkMode>(), Ok(UsbLinkMode::Aoa));
        assert_eq!("accessory".parse::<UsbLinkMode>(), Ok(UsbLinkMode::Aoa));
        assert_eq!("adb".parse::<UsbLinkMode>(), Ok(UsbLinkMode::Adb));
        let e = "serial".parse::<UsbLinkMode>().unwrap_err();
        assert!(e.contains("unknown USB link 'serial'"), "{e}");
    }

    #[test]
    fn auto_start_is_asked_once_per_plug_in() {
        let _g = AUTO_START_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        phone_absent();
        assert!(take_auto_start(), "first attempt after a plug-in");
        assert!(!take_auto_start(), "not again while it stays plugged in");
        phone_absent();
        assert!(take_auto_start(), "unplugged and plugged back");
        let eof = anyhow::Error::new(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "eof",
        ));
        assert!(auto_start_applies(true, &eof));
        assert!(!auto_start_applies(false, &eof));
        assert!(!auto_start_applies(true, &anyhow::anyhow!("timed out")));
    }

    #[cfg(unix)]
    #[test]
    fn the_adb_key_is_named_after_this_host() {
        let from_os = sys_hostname().expect("gethostname works");
        assert!(!from_os.is_empty());
        #[cfg(target_os = "linux")]
        assert_eq!(
            from_os.trim(),
            std::fs::read_to_string("/proc/sys/kernel/hostname")
                .unwrap()
                .trim()
        );
        assert_eq!(this_host_name(), format!("etph@{}", from_os.trim()));
    }

    #[test]
    fn pro_required_code_counts_whatever_the_wording() {
        use crate::protocol::{ErrorCode, ProtocolError};
        let e = anyhow::Error::new(ProtocolError::PeerError {
            code: ErrorCode::ProRequired,
            message: "Wi-Fi needs ETPH Pro".into(),
        });
        assert_eq!(pro_required(&e).as_deref(), Some("Wi-Fi needs ETPH Pro"));
    }

    #[tokio::test]
    async fn waiting_for_pro_retries_once_a_minute() {
        use crate::protocol::{ErrorCode, ProtocolError};
        tokio::time::pause();
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let t0 = tokio::time::Instant::now();
        let r = run_with_retry(
            RetryPolicy {
                reconnect: true,
                max_retries: 3,
            },
            rx,
            None,
            |n| async move {
                // more than the budget = a retry loop that never ends (fail fast, don't hang)
                assert!(n <= 3, "attempt {n} of a 3-attempt budget");
                Err::<SessionEnd, _>(anyhow::Error::new(ProtocolError::PeerError {
                    code: ErrorCode::ProRequired,
                    message: "needs Pro".into(),
                }))
            },
        )
        .await;
        assert!(r.is_err());
        let waited = t0.elapsed();
        assert!(
            waited >= Duration::from_secs(120),
            "two 60 s waits, not the 1-2 s backoff: {waited:?}"
        );
    }

    /// While it waits for Pro, the GUI shows what to do on the phone (not "reconnecting").
    #[tokio::test]
    async fn waiting_for_pro_tells_the_gui_what_to_do() {
        use crate::protocol::{ErrorCode, ProtocolError};
        tokio::time::pause();
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let svc = ConnectionService::new();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (svc2, seen2) = (svc.clone(), seen.clone());
        let r = run_with_retry(
            RetryPolicy {
                reconnect: true,
                max_retries: 2,
            },
            rx,
            Some(svc),
            move |n| {
                assert!(n <= 2, "attempt {n} of a 2-attempt budget");
                seen2.lock().unwrap().push(svc2.state());
                async {
                    Err::<SessionEnd, _>(anyhow::Error::new(ProtocolError::PeerError {
                        code: ErrorCode::ProRequired,
                        message: "Pro required on the phone: routers".into(),
                    }))
                }
            },
        )
        .await;
        assert!(r.is_err());
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        match &seen[1] {
            ConnectionState::Error { message } => assert_eq!(
                message,
                &crate::identity::pro_required_hint("Pro required on the phone: routers")
            ),
            other => panic!("second attempt saw {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_plan_whose_phone_is_unreachable_fails() {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let mut opts = tcp_opts(false);
        opts.addr = SocketAddr::from(([127, 0, 0, 1], port));
        let plan = SessionPlan {
            target: Target::Tcp {
                opts,
                adb_port: None,
            },
            tun_name: "etphtest9".into(),
            filter: FilterConfig::default(),
            host: HostIntegration::default(),
        };
        let (_tx, rx) = shutdown_channel();
        let r = run_plan(
            &plan,
            RetryPolicy {
                reconnect: false,
                max_retries: 1,
            },
            rx,
            None,
            None,
        )
        .await;
        assert!(r.is_err());
    }

    #[test]
    fn adb_forwarding_to_a_phone_that_is_not_there_fails() {
        assert!(setup_adb_forwarding_for(18888, Some("no-such-phone-serial")).is_err());
        let phone_on_usb = Command::new("adb")
            .arg("get-state")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !phone_on_usb {
            assert!(setup_adb_forwarding(18888).is_err());
        }
    }

    #[test]
    fn macos_dns_service_script() {
        let s = macos_dns_script("utun7", "10.0.0.1", "10.0.0.2", "9.9.9.9");
        assert!(s.starts_with("d.init\n"));
        assert!(s.contains("d.add Addresses * 10.0.0.1\n"));
        assert!(s.contains("d.add Router 10.0.0.2\n"));
        assert!(s.contains("set State:/Network/Service/etphonehome-utun7/IPv4\n"));
        assert!(s.contains("d.add ServerAddresses * 9.9.9.9\n"));
        assert!(s.ends_with("set State:/Network/Service/etphonehome-utun7/DNS\n"));
    }
}

#[cfg(test)]
mod filter_check_tests {
    use super::*;

    fn file(tag: &str, body: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("etph-fc-{}-{tag}.toml", std::process::id()));
        std::fs::write(&p, body).unwrap();
        p
    }

    #[test]
    fn reports_active_disabled_unusable_missing_and_never_quotes_the_file() {
        let body =
            "[[profiles]]\nname = \"a\"\ntype = \"wifi\"\nhost = \"h\"\ntoken = \"SENTINEL\"\n\
            [profiles.filter]\nenabled = true\nmode = \"blacklist\"\n\
            [[profiles.filter.rules]]\nid = \"r\"\naction = \"block\"\ndest_port = \"8o\"\n\
            [[profiles]]\nname = \"b\"\ntype = \"usb\"\n";
        let p = file("a", body);
        let all = filter_check_at(&p, None);
        assert_eq!(all.code, 1);
        assert!(all.text.contains("a: UNUSABLE"), "{}", all.text);
        assert!(all.text.contains("b: disabled"), "{}", all.text);
        assert_eq!(filter_check_at(&p, Some("b")).code, 0);
        assert_eq!(filter_check_at(&p, Some("nope")).code, 2);
        let bad = file("b", "[[profiles]]\nname = \"a\"\ntoken = 12345SENTINEL\n");
        let r = filter_check_at(&bad, None);
        assert_eq!(r.code, 2);
        assert!(!r.text.contains("SENTINEL") && !r.json.to_string().contains("SENTINEL"));
        for f in [p, bad] {
            let _ = std::fs::remove_file(f);
        }
    }

    /// Not a test: `ETPH_DUMP_CONFIG=file ETPH_DUMP_PROFILE=name ETPH_DUMP_OUT=file cargo
    /// test -- --ignored dump_encoded_update` writes the frame `connect` sends first
    /// (`session.rs`: `Message::ConfigUpdate(filter.to_config_update())`), for the
    /// filter-check proof to compare with.
    #[test]
    #[ignore]
    fn dump_encoded_update() {
        let var = |k: &str| std::env::var(k).unwrap();
        let cfg = load_config_at(Path::new(&var("ETPH_DUMP_CONFIG"))).unwrap();
        let p = cfg.get_profile(&var("ETPH_DUMP_PROFILE")).unwrap();
        let mut frame = Vec::new();
        crate::protocol::Message::ConfigUpdate(p.filter.to_config_update())
            .write_to(&mut frame)
            .unwrap();
        std::fs::write(var("ETPH_DUMP_OUT"), frame).unwrap();
    }
}
