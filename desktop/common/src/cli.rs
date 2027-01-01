//! The `etphonehome` command line, shared by the Linux and Windows binaries
//! (which used to carry two ~1100-line, slowly diverging copies of it -- the
//! Windows one had already lost `--tls`).
//!
//! Help standard (checked by the help check (check-help.py) on the built binary):
//! every command is in one group (`GROUPS`), has one plain line and an example, a
//! command that needs arguments prints its help when given none, lines are at most
//! 80 columns, NO_COLOR is respected, a typo gets "did you mean".

use crate::config::{self, Config};
use crate::filter::FilterConfig;
use crate::host::{self, HostIntegration, StatusFile, TunAddressing};
use crate::protocol::capabilities;
use crate::runner::{self, RetryPolicy, SessionPlan, Target, DEFAULT_PORT};
use crate::session::ConnectOptions;
use anyhow::{Context, Result};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use log::{info, warn};
use std::net::SocketAddr;
use std::time::Duration;

/// Help width: clap does not wrap when the output is not a terminal, which made
/// `--help` lines up to 190 columns in pipes and logs.
pub const HELP_WIDTH: usize = 80;

#[derive(Parser, Debug)]
#[command(name = "etphonehome", version, arg_required_else_help = true)]
#[command(about = "Share your phone's internet with this computer")]
pub struct Cli {
    /// Config file to use (default: $ETPHONEHOME_CONFIG, else your own config
    /// folder, also under sudo)
    #[arg(long, global = true, hide = true, value_name = "FILE")]
    pub config: Option<std::path::PathBuf>,

    /// This computer is a router (OpenWrt sets it; also $ETPH_ROUTER=1). Needs
    /// ETPH Pro on the phone
    #[arg(long, global = true, hide = true)]
    pub router: bool,

    #[command(subcommand)]
    pub command: Commands,
}

/// The command list shown by `etphonehome --help`: group heading, then its commands.
/// Every visible command must be in exactly one group (a test enforces it).
pub const GROUPS: &[(&str, &[&str])] = &[
    ("Connect", &["usb", "wifi", "bluetooth", "connect"]),
    (
        "Saved phones",
        &[
            "list-profiles",
            "save-profile",
            "rename-profile",
            "delete-profile",
            "forget-token",
            "filter-check",
            "config",
        ],
    ),
    (
        "Router and service",
        &["auto", "service", "ctl", "adb-keygen"],
    ),
    (
        "Find and fix",
        &[
            "usb-list",
            "discover-wifi",
            "discover-ip",
            "setup-adb",
            "adb-fingerprint",
            "completions",
        ],
    ),
];

/// Shared by every connecting subcommand.
#[derive(clap::Args, Debug, Clone)]
pub struct RetryArgs {
    /// Connect again when the connection drops; `--reconnect=false` turns it
    /// off (default: `auto_reconnect` in the config, true)
    #[arg(short, long, num_args = 0..=1, default_missing_value = "true")]
    pub reconnect: Option<bool>,

    /// Give up after this many attempts, 0 = never (default: `max_retries` in
    /// the config, 0)
    #[arg(long)]
    pub max_retries: Option<u32>,
}

/// How the session plugs into the host (routers: OpenWrt netifd), shared
/// by every connecting subcommand.
#[derive(clap::Args, Debug, Clone, Default)]
pub struct HostArgs {
    /// USB phones: `auto` (no USB debugging needed when the phone offers
    /// it, else adb), `aoa` (no debugging needed) or `adb`
    #[arg(
        long,
        value_name = "auto|aoa|adb",
        default_value = "auto",
        env = "ETPH_USB_LINK"
    )]
    pub usb_link: crate::runner::UsbLinkMode,
    /// Do not add a default route or DNS (a router's own network setup does)
    #[arg(long)]
    pub no_routes: bool,
    /// Run this after the connection is up, as `<script> up` (variables:
    /// ETPH_IFNAME, ETPH_LOCAL, ETPH_PREFIX, ETPH_PEER, ETPH_DNS, ETPH_DEVICE,
    /// ETPH_TRANSPORT)
    #[arg(long, value_name = "SCRIPT")]
    pub up_script: Option<std::path::PathBuf>,
    /// Run this after a connection ended, as `<script> down` (same variables
    /// plus ETPH_REASON)
    #[arg(long, value_name = "SCRIPT")]
    pub down_script: Option<std::path::PathBuf>,
    /// Keep a JSON status (state, phone, bytes, last error) in this file
    #[arg(long, value_name = "FILE")]
    pub status_file: Option<std::path::PathBuf>,
    /// This computer's end of the link, A.B.C.D[/prefix] (default 10.0.0.1/24)
    #[arg(long, value_name = "ADDR")]
    pub tun_address: Option<String>,
    /// The phone's end of the link (default: the next address)
    #[arg(long, value_name = "ADDR")]
    pub tun_peer: Option<String>,
    /// DNS server to use instead of the phone's (default 8.8.8.8)
    #[arg(long, value_name = "IPV4")]
    pub dns: Option<std::net::Ipv4Addr>,
}

impl HostArgs {
    fn integration(
        &self,
        transport: &str,
        target: &str,
        interface: &str,
        adb_serial: Option<String>,
    ) -> Result<HostIntegration> {
        let tun = match &self.tun_address {
            Some(a) => TunAddressing::parse(a, self.tun_peer.as_deref())?,
            None if self.tun_peer.is_some() => {
                TunAddressing::parse("10.0.0.1/24", self.tun_peer.as_deref())?
            }
            None => TunAddressing::default(),
        };
        Ok(HostIntegration {
            manage_routes: !self.no_routes,
            up_script: self.up_script.clone(),
            down_script: self.down_script.clone(),
            status: self
                .status_file
                .clone()
                .map(|p| StatusFile::new(p, transport, target, interface)),
            tun,
            adb_serial,
            usb_native: false,
            usb_link: self.usb_link,
            adb_tcp: None,
            dns_override: self.dns,
        })
    }
}

/// What `etphonehome ctl` can ask the running service.
#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq)]
pub enum CtlAction {
    /// Show whether a phone is connected
    Status,
    /// Connect to the phone on the USB cable
    Usb,
    /// Connect to a saved phone (needs its name)
    Connect,
    /// Disconnect
    Disconnect,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Share the phone's internet over a USB cable
    ///
    /// Plug the phone in and tap OK when it asks. USB debugging is not needed.
    #[command(
        after_help = "Example:\n  sudo etphonehome usb\n  sudo etphonehome usb --reconnect=false"
    )]
    Usb {
        /// Port the phone app listens on
        #[arg(short, long, default_value_t = DEFAULT_PORT)]
        port: u16,
        /// Name of the network adapter to create (default: `interface` in
        /// the config, etph0)
        #[arg(short, long)]
        interface: Option<String>,
        /// Which phone, when several are plugged in (see `usb-list`)
        #[arg(long)]
        adb_serial: Option<String>,
        /// Talk to the phone over the cable directly, without the adb tool
        /// (routers)
        #[arg(long)]
        native: bool,
        /// Talk to an adb that listens on the network (HOST:PORT)
        #[arg(long, value_name = "HOST:PORT")]
        adb_tcp: Option<String>,
        #[command(flatten)]
        retry: RetryArgs,
        #[command(flatten)]
        net: HostArgs,
    },

    /// Share the phone's internet over WiFi
    ///
    /// Needs the phone's address and the pairing token the app shows. Put
    /// the token in $ETPH_TOKEN so it stays out of `ps`.
    #[command(
        arg_required_else_help = true,
        after_help = "Example:\n  export ETPH_TOKEN=AbC123XyZ4567890\n  sudo -E etphonehome wifi --host 192.168.1.50"
    )]
    Wifi {
        /// The phone's address or name
        #[arg(short = 'H', long)]
        host: String,
        /// Port the phone app listens on
        #[arg(short, long, default_value_t = DEFAULT_PORT)]
        port: u16,
        /// Name of the network adapter to create (default: `interface` in
        /// the config, etph0)
        #[arg(short, long)]
        interface: Option<String>,
        /// Pairing token shown in the phone app (or $ETPH_TOKEN)
        #[arg(short = 't', long, env = "ETPH_TOKEN", hide_env_values = true)]
        token: Option<String>,
        /// Encrypt the connection (the default; kept for old scripts)
        #[arg(long, overrides_with = "no_tls")]
        tls: bool,
        /// Do not encrypt (the app allows this only when its "Require
        /// encryption" switch is off)
        #[arg(long, overrides_with = "tls")]
        no_tls: bool,
        #[command(flatten)]
        retry: RetryArgs,
        #[command(flatten)]
        net: HostArgs,
    },

    /// Share the phone's internet over Bluetooth (Linux)
    #[command(
        arg_required_else_help = true,
        after_help = "Example:\n  export ETPH_TOKEN=AbC123XyZ4567890\n  sudo -E etphonehome bluetooth --address AA:BB:CC:DD:EE:FF"
    )]
    Bluetooth {
        /// The phone's Bluetooth address, or its name as paired
        #[arg(short = 'a', long)]
        address: String,
        /// Pairing token shown in the phone app (or $ETPH_TOKEN)
        #[arg(short = 't', long, env = "ETPH_TOKEN", hide_env_values = true)]
        token: Option<String>,
        /// Name of the network adapter to create (default: `interface` in
        /// the config, etph0)
        #[arg(short, long)]
        interface: Option<String>,
        #[command(flatten)]
        retry: RetryArgs,
        #[command(flatten)]
        net: HostArgs,
    },

    /// For routers: USB if a phone is plugged in, else WiFi
    ///
    /// Chosen again on every attempt. WiFi is used only when --host is given.
    #[command(after_help = "Example:\n  etphonehome auto --host 192.168.1.50 --reconnect")]
    Auto {
        /// Port the phone app listens on over USB
        #[arg(short, long, default_value_t = DEFAULT_PORT)]
        port: u16,
        /// WiFi fallback: the phone's address
        #[arg(short = 'H', long)]
        host: Option<String>,
        /// WiFi fallback: the app's port
        #[arg(long, default_value_t = DEFAULT_PORT)]
        wifi_port: u16,
        /// WiFi fallback: pairing token (or $ETPH_TOKEN)
        #[arg(short = 't', long, env = "ETPH_TOKEN", hide_env_values = true)]
        token: Option<String>,
        /// WiFi fallback without encryption
        #[arg(long)]
        no_tls: bool,
        /// Which USB phone, when several are plugged in
        #[arg(long)]
        adb_serial: Option<String>,
        /// Name of the network adapter to create (default: `interface` in
        /// the config, etph0)
        #[arg(short, long)]
        interface: Option<String>,
        #[command(flatten)]
        retry: RetryArgs,
        #[command(flatten)]
        net: HostArgs,
    },

    /// Run the background helper the tray app and `ctl` talk to
    ///
    /// Started for you by launchd (macOS), the ETPH service (Windows) and rc.d
    /// (FreeBSD), as root.
    #[command(after_help = "Example:\n  sudo etphonehome service")]
    Service {
        /// Name of the network adapter to create
        #[arg(short, long, default_value = "etph0")]
        interface: String,
        /// Control socket (Unix)
        #[arg(long, value_name = "PATH")]
        control: Option<std::path::PathBuf>,
        /// Started by the Windows service manager (set by the installer)
        #[arg(long, hide = true)]
        windows_service: bool,
    },

    /// Tell the running helper what to do
    #[command(
        arg_required_else_help = true,
        after_help = "Example:\n  etphonehome ctl status\n  etphonehome ctl connect my-phone"
    )]
    Ctl {
        /// What to do
        #[arg(value_enum)]
        action: CtlAction,
        /// Name of the saved phone, for `connect`
        profile: Option<String>,
        /// Print the helper's answer as JSON
        #[arg(long)]
        json: bool,
    },

    /// List the phones plugged into this computer
    #[command(after_help = "Example:\n  etphonehome usb-list\n  etphonehome usb-list --json")]
    UsbList {
        /// JSON (for scripts and LuCI)
        #[arg(long)]
        json: bool,
    },

    /// Make this device's USB debugging key now and print it
    ///
    /// Key generation takes a while on a router; `usb` makes the key itself
    /// when it is missing.
    #[command(after_help = "Example:\n  etphonehome adb-keygen")]
    AdbKeygen,

    /// Forward a computer port to the phone app by hand
    ///
    /// For the USB debugging link; `usb` does this for you.
    #[command(after_help = "Example:\n  etphonehome setup-adb --port 8888")]
    SetupAdb {
        /// Port the phone app listens on
        #[arg(short, long, default_value_t = DEFAULT_PORT)]
        port: u16,
    },

    /// Show the WiFi address of a phone that is plugged in
    #[command(after_help = "Example:\n  etphonehome discover-ip")]
    DiscoverIp,

    /// Show the key fingerprint the phone asks you to allow
    ///
    /// The phone's "Allow USB debugging?" box shows it; routers have no
    /// screen to compare with.
    #[command(after_help = "Example:\n  etphonehome adb-fingerprint")]
    AdbFingerprint {
        /// Public key file (default: $HOME/.android/adbkey.pub)
        #[arg(long)]
        key: Option<std::path::PathBuf>,
    },

    /// Find phones on the WiFi network
    #[command(
        after_help = "Example:\n  etphonehome discover-wifi\n  etphonehome discover-wifi --timeout 10"
    )]
    DiscoverWifi {
        /// Seconds to look
        #[arg(short, long, default_value = "5")]
        timeout: u64,
        /// Print the phones found as JSON (for scripts and LuCI)
        #[arg(long)]
        json: bool,
    },

    /// Connect to a saved phone
    #[command(
        arg_required_else_help = true,
        after_help = "Example:\n  sudo etphonehome connect my-phone"
    )]
    Connect {
        /// Name of the saved phone (see `list-profiles`)
        profile_name: String,
        /// Name of the network adapter to create (default: `interface` in
        /// the config, etph0)
        #[arg(short, long)]
        interface: Option<String>,
        #[command(flatten)]
        retry: RetryArgs,
        #[command(flatten)]
        net: HostArgs,
    },

    /// List the saved phones
    #[command(after_help = "Example:\n  etphonehome list-profiles")]
    ListProfiles,

    /// Check the traffic filter of a saved phone before connecting
    ///
    /// Reads the config only: no connection is made and nothing is changed.
    /// It runs the check `connect` runs, so it reports what would make
    /// `connect` refuse: rules with an address or port the phone cannot use,
    /// more rules than the phone takes (1024) or more than one message holds
    /// (65535 bytes). A filter that is off (`enabled = false`) is reported as
    /// disabled. Without a name every saved phone is checked. Exit status: 0
    /// all usable, 1 a filter is unusable, 2 no such phone or unreadable config.
    #[command(
        after_help = "Examples:\n  etphonehome filter-check my-phone\n  etphonehome filter-check --json"
    )]
    FilterCheck {
        /// Name of the saved phone (default: all)
        name: Option<String>,
        /// Print the result as JSON (for scripts)
        #[arg(long)]
        json: bool,
    },

    /// Save a phone, or change a saved one
    ///
    /// The token you give is kept for this phone only. Saving again keeps the
    /// token unless you give a new one.
    #[command(
        arg_required_else_help = true,
        after_help = "Example:\n  etphonehome save-profile my-phone --type wifi --host 192.168.1.50 \\\n    --token AbC123XyZ4567890"
    )]
    SaveProfile {
        /// Name for the saved phone
        name: String,
        /// How it connects: usb, wifi or bluetooth
        #[arg(short = 't', long = "type", visible_alias = "conn-type")]
        conn_type: String,
        /// WiFi: the phone's address
        #[arg(long)]
        host: Option<String>,
        /// Port the phone app listens on
        #[arg(short, long)]
        port: Option<u16>,
        /// Bluetooth: the phone's address, or its name as paired
        #[arg(short = 'a', long)]
        address: Option<String>,
        /// A note shown in the list
        #[arg(short, long)]
        description: Option<String>,
        /// Pairing token shown in the phone app (or $ETPH_TOKEN); kept for
        /// this phone only
        #[arg(long, env = "ETPH_TOKEN", hide_env_values = true)]
        token: Option<String>,
    },

    /// Forget a saved phone
    #[command(
        arg_required_else_help = true,
        after_help = "Example:\n  etphonehome delete-profile my-phone"
    )]
    DeleteProfile {
        /// Name of the saved phone
        name: String,
    },

    /// Give a saved phone a new name
    #[command(
        arg_required_else_help = true,
        after_help = "Example:\n  etphonehome rename-profile my-phone work-phone"
    )]
    RenameProfile {
        /// Current name
        from: String,
        /// New name
        to: String,
    },

    /// Remove the pairing token of a saved phone
    ///
    /// Also removes the old shared token of its type. Connecting to that phone
    /// then needs a new token.
    #[command(
        arg_required_else_help = true,
        after_help = "Example:\n  etphonehome forget-token my-phone"
    )]
    ForgetToken {
        /// Name of the saved phone
        name: String,
    },

    /// Show or change the default settings
    #[command(arg_required_else_help = true, subcommand_required = true)]
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },

    /// Print shell completion code
    #[cfg(feature = "completions")]
    #[command(
        arg_required_else_help = true,
        after_help = "Example:\n  etphonehome completions bash > ~/.local/share/bash-completion/completions/etphonehome"
    )]
    Completions {
        /// Your shell
        shell: clap_complete::Shell,
    },

    /// Print the manual page (roff)
    #[cfg(feature = "completions")]
    #[command(
        hide = true,
        after_help = "Example:\n  etphonehome man > etphonehome.1"
    )]
    Man,
}

#[derive(Subcommand, Debug)]
pub enum ConfigAction {
    /// Show settings and their defaults
    #[command(
        after_help = "Example:\n  etphonehome config get\n  etphonehome config get default.auto_reconnect"
    )]
    Get {
        /// Setting name, like default.interface (none = show all)
        key: Option<String>,
    },
    /// Change a setting
    #[command(
        arg_required_else_help = true,
        after_help = "Example:\n  etphonehome config set default.auto_reconnect false"
    )]
    Set {
        /// Setting name, like default.interface
        key: String,
        /// New value
        value: String,
    },
}

/// The command with the help standard applied: grouped command list, 80 columns,
/// no global options repeated under every command.
pub fn command() -> clap::Command {
    let mut cmd = Cli::command();
    let mut list = String::new();
    for (group, names) in GROUPS {
        list.push_str(&format!("{group}:\n"));
        for n in *names {
            if let Some(sub) = cmd.find_subcommand(n) {
                let about = sub.get_about().map(|a| a.to_string()).unwrap_or_default();
                list.push_str(&format!("  {n:<16}{about}\n"));
            }
        }
        list.push('\n');
    }
    list.push_str(
        "For every command (before or after its name):\n  \
         --config <FILE>  Config file to use (default: $ETPHONEHOME_CONFIG, else\n                   \
         your own config folder, also under sudo)\n  \
         --router         This computer is a router (OpenWrt sets it; also\n                   \
         $ETPH_ROUTER=1). Needs ETPH Pro on the phone\n\n\
         Examples:\n  sudo etphonehome usb\n  etphonehome wifi --help\n\n\
         Options:\n  -h, --help     Print help\n  -V, --version  Print version\n",
    );
    cmd = cmd
        .help_template("{about}\n\n{usage-heading} {usage}{after-help}")
        .after_help(list.clone())
        .after_long_help(list);
    tidy(cmd)
}

fn tidy(cmd: clap::Command) -> clap::Command {
    let names: Vec<String> = cmd
        .get_subcommands()
        .map(|s| s.get_name().to_string())
        .collect();
    let mut cmd = cmd.term_width(HELP_WIDTH).max_term_width(HELP_WIDTH);
    for n in names {
        cmd = cmd.mut_subcommand(&n, tidy);
    }
    cmd
}

/// Machine-readable description of the whole command tree (`etphonehome
/// --dump-commands`, hidden): ci/check-parity.py reads it, ci/parity.toml mirrors it.
pub fn dump_commands() -> serde_json::Value {
    fn arg(a: &clap::Arg) -> serde_json::Value {
        let values: Vec<String> = a
            .get_possible_values()
            .iter()
            .map(|v| v.get_name().to_string())
            .collect();
        let defaults: Vec<String> = a
            .get_default_values()
            .iter()
            .map(|v| v.to_string_lossy().to_string())
            .collect();
        serde_json::json!({
            "id": a.get_id().as_str(),
            "long": a.get_long(),
            "short": a.get_short().map(|c| c.to_string()),
            "aliases": a.get_all_aliases().unwrap_or_default(),
            "positional": a.is_positional(),
            "required": a.is_required_set(),
            "global": a.is_global_set(),
            "env": a.get_env().map(|e| e.to_string_lossy().to_string()),
            "default": defaults,
            "values": values,
            "help": a.get_help().map(|h| h.to_string()).unwrap_or_default(),
        })
    }
    fn walk(c: &clap::Command, path: &str) -> serde_json::Value {
        let args: Vec<serde_json::Value> = c
            .get_arguments()
            .filter(|a| {
                (!a.is_hide_set() || a.is_global_set()) && !(a.is_global_set() && !path.is_empty())
            })
            .filter(|a| !matches!(a.get_id().as_str(), "help" | "version"))
            .map(arg)
            .collect();
        let subs: Vec<serde_json::Value> = c
            .get_subcommands()
            .filter(|s| s.get_name() != "help")
            .map(|s| walk(s, &format!("{path} {}", s.get_name())))
            .collect();
        let group = GROUPS
            .iter()
            .find(|(_, names)| names.contains(&c.get_name()))
            .map(|(g, _)| *g);
        serde_json::json!({
            "name": c.get_name(),
            "path": path.trim(),
            "hidden": c.is_hide_set(),
            "group": group,
            "about": c.get_about().map(|a| a.to_string()).unwrap_or_default(),
            "after_help": c.get_after_help().map(|a| a.to_string()).unwrap_or_default(),
            "arg_required_else_help": c.is_arg_required_else_help_set(),
            "args": args,
            "subcommands": subs,
        })
    }
    let settings: Vec<serde_json::Value> = config::SETTINGS
        .iter()
        .map(|s| {
            serde_json::json!({"key": s.key(), "default": s.default, "allowed": s.allowed,
                               "text": s.text, "flag": s.flag})
        })
        .collect();
    let mut tree = walk(&command(), "");
    tree["settings"] = serde_json::Value::Array(settings);
    tree["config_keys"] = serde_json::json!(config_keys());
    tree
}

/// Every key the config file can hold, from the real `Config` type (serialised
/// default plus a filled-in profile), so a new field shows up here by itself.
pub fn config_keys() -> Vec<String> {
    fn keys(prefix: &str, v: &toml::Value, out: &mut Vec<String>) {
        if let toml::Value::Table(t) = v {
            for (k, v) in t {
                let key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                match v {
                    toml::Value::Table(_) => keys(&key, v, out),
                    toml::Value::Array(a) if k == "profiles" => {
                        for item in a {
                            keys("profiles", item, out);
                        }
                    }
                    _ => out.push(key),
                }
            }
        }
    }
    let mut cfg = Config::default();
    cfg.profiles.push(config::Profile {
        name: "x".into(),
        connection_type: config::ConnectionType::Wifi,
        description: Some("x".into()),
        port: Some(1),
        host: Some("x".into()),
        address: Some("x".into()),
        token: Some("x".into()),
        filter: FilterConfig {
            enabled: true,
            ..FilterConfig::default()
        },
    });
    let mut out = Vec::new();
    if let Ok(v) = toml::Value::try_from(&cfg) {
        keys("", &v, &mut out);
    }
    out.sort();
    out.dedup();
    out
}

/// What to tell the user when `ctl` cannot reach the service, per OS.
pub fn service_down_hint() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "The ETPH service is not running. Start it with:\n  sudo launchctl kickstart -k system/solutions.errant.etph"
    }
    #[cfg(windows)]
    {
        "The ETPH service is not running. Start it from an Administrator PowerShell:\n  Start-Service ETPH"
    }
    #[cfg(target_os = "freebsd")]
    {
        "The ETPH service is not running. Start it with:\n  sudo service etphonehome start"
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "freebsd")))]
    {
        "The ETPH service is not running. On Linux you rarely need it: connect with\n`sudo etphonehome usb`. To use `ctl` anyway, start it with:\n  sudo etphonehome service"
    }
}

/// Platform hooks the binaries provide.
pub struct Platform {
    pub name: &'static str,
    /// Whether we have the privileges needed to create a TUN device.
    pub privileged: fn() -> bool,
    pub elevate_hint: &'static str,
}

/// A flag wins for this run; otherwise the config's `[default]` (one meaning for
/// every command: `connect`, `usb`, `wifi`, `bluetooth`, `auto`, the GUI).
fn policy(retry: &RetryArgs, default: &config::DefaultSettings) -> RetryPolicy {
    RetryPolicy {
        reconnect: retry.reconnect.unwrap_or(default.auto_reconnect),
        max_retries: retry.max_retries.unwrap_or(default.max_retries),
    }
}

/// The config for commands that work without a saved profile: `[default]`,
/// `[auth] tls_enabled` and `[advanced] timeout` still apply to them. A config
/// that cannot be read is reported and the built-in defaults are used.
fn adhoc_config() -> Config {
    match Config::load_or_default() {
        Ok(c) => c,
        Err(e) => {
            warn!("Ignoring the config file ({e:#}); using the built-in defaults");
            Config::default()
        }
    }
}

fn tcp_plan(
    addr: SocketAddr,
    caps: u32,
    token: Option<String>,
    tls: bool,
    adb_port: Option<u16>,
    interface: String,
    timeout: Duration,
) -> SessionPlan {
    SessionPlan {
        target: Target::Tcp {
            opts: ConnectOptions {
                addr,
                capabilities: caps,
                token,
                tls,
                timeout,
            },
            adb_port,
        },
        tun_name: interface,
        // Ad-hoc connections have no saved filter; use a profile for rules.
        filter: FilterConfig::default(),
        host: HostIntegration::default(),
    }
}

fn warn_unprivileged(platform: &Platform) {
    if !(platform.privileged)() {
        warn!("Not running with administrator rights; TUN interface creation will likely fail.");
        warn!("{}", platform.elevate_hint);
    }
}

/// Parse the command line and run it.
pub async fn main(platform: Platform) -> Result<()> {
    if std::env::args().nth(1).as_deref() == Some("--dump-commands") {
        println!("{}", serde_json::to_string_pretty(&dump_commands())?);
        return Ok(());
    }
    let matches = command().get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    run(cli, platform).await
}

/// Run an already-parsed command line.
pub async fn run(cli: Cli, platform: Platform) -> Result<()> {
    log::debug!(
        "etphonehome {} on {} (config: {})",
        env!("CARGO_PKG_VERSION"),
        platform.name,
        cli.config
            .clone()
            .or_else(|| Config::default_path().ok())
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    );
    if cli.router {
        crate::identity::set_router(true);
    }
    if let Some(path) = &cli.config {
        std::env::set_var("ETPHONEHOME_CONFIG", path);
    }
    let cfg_path = || Config::default_path();
    host::install_retry_signal();

    match cli.command {
        Commands::Usb {
            port,
            interface,
            adb_serial,
            native,
            adb_tcp,
            retry,
            net,
        } => {
            warn_unprivileged(&platform);
            let cfg = adhoc_config();
            let interface = interface.unwrap_or_else(|| cfg.default.interface.clone());
            let target = if native || adb_tcp.is_some() {
                format!("phone port {port} (built-in ADB host)")
            } else {
                format!("127.0.0.1:{port} (adb forward)")
            };
            let mut integration = net.integration("usb", &target, &interface, adb_serial)?;
            integration.usb_native = native;
            integration.adb_tcp = adb_tcp;
            let mut plan = tcp_plan(
                SocketAddr::from(([127, 0, 0, 1], port)),
                capabilities::USB,
                None,
                false,
                Some(port),
                interface,
                cfg.connect_timeout(),
            );
            plan.host = integration;
            runner::run_plan(
                &plan,
                policy(&retry, &cfg.default),
                runner::ctrl_c_shutdown(),
                None,
                None,
            )
            .await
        }
        Commands::Wifi {
            host: wifi_host,
            port,
            interface,
            token,
            tls,
            no_tls,
            retry,
            net,
        } => {
            let cfg = adhoc_config();
            // The last of --tls / --no-tls wins; with neither, `[auth] tls_enabled` (true).
            let tls = if tls {
                true
            } else if no_tls {
                false
            } else {
                cfg.auth.tls_enabled
            };
            let interface = interface.unwrap_or_else(|| cfg.default.interface.clone());
            warn_unprivileged(&platform);
            if token.is_none() {
                warn!(
                    "No --token given; the Android app rejects WiFi connections without its token"
                );
            }
            let integration =
                net.integration("wifi", &format!("{wifi_host}:{port}"), &interface, None)?;
            let addr = runner::resolve_addr(&wifi_host, port).await?;
            let mut plan = tcp_plan(
                addr,
                capabilities::WIFI,
                token,
                tls,
                None,
                interface,
                cfg.connect_timeout(),
            );
            plan.host = integration;
            runner::run_plan(
                &plan,
                policy(&retry, &cfg.default),
                runner::ctrl_c_shutdown(),
                None,
                None,
            )
            .await
        }
        Commands::Bluetooth {
            address,
            token,
            interface,
            retry,
            net,
        } => {
            warn_unprivileged(&platform);
            let config = adhoc_config();
            let interface = interface.unwrap_or_else(|| config.default.interface.clone());
            let token = token.or_else(|| {
                (!config.auth.bluetooth_token.is_empty())
                    .then(|| config.auth.bluetooth_token.clone())
            });
            let integration = net.integration("bluetooth", &address, &interface, None)?;
            let plan = SessionPlan {
                target: Target::Bluetooth { address, token },
                tun_name: interface,
                filter: FilterConfig::default(),
                host: integration,
            };
            runner::run_plan(
                &plan,
                policy(&retry, &config.default),
                runner::ctrl_c_shutdown(),
                None,
                None,
            )
            .await
        }
        Commands::Auto {
            port,
            host: wifi_host,
            wifi_port,
            token,
            no_tls,
            adb_serial,
            interface,
            retry,
            net,
        } => {
            warn_unprivileged(&platform);
            let cfg = adhoc_config();
            let interface = interface.unwrap_or_else(|| cfg.default.interface.clone());
            let wifi = match &wifi_host {
                Some(h) => Some(crate::session::ConnectOptions {
                    addr: runner::resolve_addr(h, wifi_port).await?,
                    capabilities: capabilities::WIFI,
                    token: token.clone(),
                    tls: !no_tls && cfg.auth.tls_enabled,
                    timeout: cfg.connect_timeout(),
                }),
                None => None,
            };
            let plan_target = runner::Target::Auto {
                usb_port: port,
                wifi,
            };
            let mut integration = net.integration(
                "auto",
                &runner::target_label(&plan_target),
                &interface,
                adb_serial,
            )?;
            integration.usb_native = true;
            let plan = SessionPlan {
                target: plan_target,
                tun_name: interface,
                filter: FilterConfig::default(),
                host: integration,
            };
            runner::run_plan(
                &plan,
                policy(&retry, &cfg.default),
                runner::ctrl_c_shutdown(),
                None,
                None,
            )
            .await
        }
        Commands::Service {
            interface,
            control,
            windows_service: _,
        } => {
            warn_unprivileged(&platform);
            #[allow(unused_mut)]
            let mut opts = crate::daemon::Options {
                interface,
                ..Default::default()
            };
            #[cfg(unix)]
            if let Some(c) = control {
                opts.control = c;
            }
            #[cfg(not(unix))]
            let _ = control;
            crate::daemon::run(opts, runner::ctrl_c_shutdown()).await
        }
        Commands::Ctl {
            action,
            profile,
            json,
        } => {
            use crate::daemon::Request;
            let req = match action {
                CtlAction::Status => Request {
                    cmd: "status".into(),
                    ..Default::default()
                },
                CtlAction::Usb => Request {
                    cmd: "connect".into(),
                    mode: Some("usb".into()),
                    ..Default::default()
                },
                CtlAction::Connect => Request {
                    cmd: "connect".into(),
                    profile: Some(profile.context(
                        "`ctl connect` needs the name of a saved phone (see `list-profiles`)",
                    )?),
                    ..Default::default()
                },
                CtlAction::Disconnect => Request {
                    cmd: "disconnect".into(),
                    ..Default::default()
                },
            };
            #[cfg(unix)]
            let reply = crate::daemon::request(&req, &crate::daemon::default_control()).await;
            #[cfg(windows)]
            let reply = crate::daemon::request(&req).await;
            let reply = reply.map_err(|e| anyhow::anyhow!("{}\n\n({e:#})", service_down_hint()))?;
            if json {
                println!("{}", serde_json::to_string(&reply)?);
            } else {
                println!("state: {}", reply.state);
                if let Some(s) = &reply.session {
                    println!("session: {s}");
                }
                if let Some(d) = &reply.device {
                    println!("phone: {d}");
                }
                if let Some(p) = reply.phone_pro {
                    println!("ETPH Pro on the phone: {}", if p { "yes" } else { "no" });
                }
                if let Some(e) = &reply.last_error {
                    println!("last error: {e}");
                }
                println!(
                    "sent {} bytes, received {} bytes",
                    reply.bytes_sent, reply.bytes_received
                );
                if !reply.profiles.is_empty() {
                    println!("profiles: {}", reply.profiles.join(", "));
                }
            }
            match reply.error {
                Some(e) => anyhow::bail!(e),
                None => Ok(()),
            }
        }
        Commands::UsbList { json } => {
            // Every phone on the USB ports: with USB debugging (adb) and/or
            // reachable over the accessory link (no USB debugging needed).
            #[cfg(target_os = "linux")]
            let phones: Vec<(String, String, String, bool, bool)> =
                crate::aoa::usb::scan(std::path::Path::new("/sys/bus/usb/devices"))
                    .into_iter()
                    .filter(|d| d.is_accessory() || d.maybe_phone())
                    .map(|d| {
                        (
                            d.serial.clone(),
                            d.name(),
                            d.port.clone(),
                            d.has_adb(),
                            d.is_accessory(),
                        )
                    })
                    .collect();
            #[cfg(all(not(target_os = "linux"), feature = "usb-libusb"))]
            let phones: Vec<(String, String, String, bool, bool)> = crate::adb::usb::find_devices()
                .into_iter()
                .map(|d| {
                    (
                        d.serial.clone(),
                        d.product.clone(),
                        d.sysfs.clone(),
                        true,
                        false,
                    )
                })
                .collect();
            #[cfg(not(any(target_os = "linux", feature = "usb-libusb")))]
            let phones: Vec<(String, String, String, bool, bool)> = Vec::new();
            if json {
                let list: Vec<serde_json::Value> = phones
                    .iter()
                    .map(|(serial, product, port, adb, acc)| {
                        serde_json::json!({"serial": serial, "product": product, "port": port,
                                           "adb": adb, "accessory_mode": acc})
                    })
                    .collect();
                println!("{}", serde_json::Value::Array(list));
            } else if phones.is_empty() {
                println!("No phone on the USB ports.");
            } else {
                for (serial, product, port, adb, acc) in &phones {
                    let how = match (adb, acc) {
                        (_, true) => "accessory mode",
                        (true, false) => "USB debugging on",
                        (false, false) => "USB debugging off (accessory link)",
                    };
                    println!("{serial}\t{product}\t(port {port}, {how})");
                }
            }
            Ok(())
        }
        Commands::AdbKeygen => {
            let dir = crate::adb::key::default_dir();
            let host = std::fs::read_to_string("/proc/sys/kernel/hostname")
                .map(|h| format!("etph@{}", h.trim()))
                .unwrap_or_else(|_| "etph@router".into());
            let key = crate::adb::key::AdbKey::load_or_create(&dir, &host)?;
            println!("{}", key.fingerprint());
            Ok(())
        }
        Commands::SetupAdb { port } => runner::setup_adb_forwarding(port),
        Commands::AdbFingerprint { key } => {
            let path = match key {
                Some(p) => p,
                None => std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default())
                    .join(".android/adbkey.pub"),
            };
            let pubkey = std::fs::read_to_string(&path).with_context(|| {
                format!(
                    "cannot read {} (adb creates it the first time it runs)",
                    path.display()
                )
            })?;
            println!("{}", host::adb_key_fingerprint(&pubkey)?);
            Ok(())
        }
        Commands::DiscoverIp => {
            let ip = runner::discover_ip_via_adb()?;
            println!("Android WiFi IP: {}", ip);
            println!("To connect via WiFi, run:");
            println!(
                "  etphonehome wifi --host {} --port {} --token <token shown in the app>",
                ip, DEFAULT_PORT
            );
            Ok(())
        }
        Commands::DiscoverWifi { timeout, json } => {
            if json {
                let found = runner::discover_mdns(Duration::from_secs(timeout)).await?;
                println!("{}", runner::discovered_json(&found));
                return Ok(());
            }
            info!(
                "Scanning for ET Phone Home devices on WiFi ({}s)...",
                timeout
            );
            let found = runner::discover_mdns(Duration::from_secs(timeout)).await?;
            if found.is_empty() {
                println!("No ET Phone Home devices found on the network.");
                println!("Make sure the phone is on the same WiFi, the app is tethering in WiFi");
                println!("mode, and the firewall allows mDNS (UDP 5353).");
                return Ok(());
            }
            println!("Found {} device(s):", found.len());
            for d in &found {
                println!("  Device: {}", d.name);
                for a in &d.addresses {
                    println!("    Address: {}:{}", a, d.port);
                }
                if !d.hostname.is_empty() {
                    println!("    Hostname: {}", d.hostname);
                }
            }
            if let Some(a) = found[0].addresses.first() {
                println!();
                println!("To connect to the first device, run:");
                println!(
                    "  etphonehome wifi --host {} --port {} --token <token>",
                    a, found[0].port
                );
                println!("Or save it as a profile:");
                println!(
                    "  etphonehome save-profile my-phone --type wifi --host {} --port {}",
                    a, found[0].port
                );
            }
            Ok(())
        }
        Commands::Connect {
            profile_name,
            interface,
            retry,
            net,
        } => {
            let path = cfg_path()?;
            let config = runner::load_config_at(&path)?;
            let profile = config.get_profile(&profile_name).with_context(|| {
                format!(
                    "Profile '{}' not found in {} (see `etphonehome list-profiles`)",
                    profile_name,
                    path.display()
                )
            })?;
            warn_unprivileged(&platform);
            let tun = interface.unwrap_or_else(|| config.default.interface.clone());
            let mut plan = runner::plan_for_profile(&config, profile, &tun).await?;
            plan.host = net.integration(
                runner::transport_name(&plan.target),
                &runner::target_label(&plan.target),
                &tun,
                None,
            )?;
            runner::run_plan(
                &plan,
                policy(&retry, &config.default),
                runner::ctrl_c_shutdown(),
                None,
                Some(profile.clone()),
            )
            .await
        }
        Commands::ListProfiles => {
            let path = cfg_path()?;
            print!(
                "{}",
                runner::format_profiles(&runner::load_config_at(&path)?)
            );
            Ok(())
        }
        Commands::FilterCheck { name, json } => {
            let report = runner::filter_check_at(&cfg_path()?, name.as_deref());
            if json {
                println!("{}", serde_json::to_string_pretty(&report.json)?);
            } else if report.code == 2 {
                eprint!("{}", report.text);
            } else {
                print!("{}", report.text);
            }
            if report.code != 0 {
                std::process::exit(report.code);
            }
            Ok(())
        }
        Commands::SaveProfile {
            name,
            conn_type,
            host,
            port,
            address,
            description,
            token,
        } => {
            let path = cfg_path()?;
            runner::save_profile_at(&path, &name, &conn_type, host, port, address, description)?;
            if let Some(t) = token.filter(|t| !t.trim().is_empty()) {
                if conn_type.eq_ignore_ascii_case("usb") {
                    println!("A USB profile needs no pairing token; the token was not saved.");
                } else {
                    // The token belongs to this profile; other phones keep theirs.
                    let mut cfg = Config::load(&path)?;
                    if let Some(p) = cfg.profiles.iter_mut().find(|p| p.name == name) {
                        p.token = Some(t.trim().to_string());
                    }
                    cfg.save(&path)?;
                }
            }
            println!("Profile '{}' saved to {}", name, path.display());
            Ok(())
        }
        Commands::DeleteProfile { name } => {
            let path = cfg_path()?;
            runner::delete_profile_at(&path, &name)?;
            println!("Profile '{}' deleted from {}", name, path.display());
            Ok(())
        }
        Commands::RenameProfile { from, to } => {
            let path = cfg_path()?;
            let mut cfg = runner::load_config_at(&path)?;
            cfg.rename_profile(&from, &to)?;
            cfg.save(&path)?;
            println!("Profile '{from}' is now called '{}'", to.trim());
            Ok(())
        }
        Commands::ForgetToken { name } => {
            let path = cfg_path()?;
            let mut cfg = runner::load_config_at(&path)?;
            let removed = cfg.forget_token(&name)?;
            cfg.save(&path)?;
            if removed {
                println!("The pairing token of '{name}' is removed. Save it again with a new token to connect.");
            } else {
                println!("'{name}' had no pairing token.");
            }
            Ok(())
        }
        Commands::Config { action } => {
            let path = cfg_path()?;
            match action {
                ConfigAction::Get { key } => {
                    let cfg = runner::load_config_at(&path)?;
                    match key {
                        Some(k) => println!("{}", config::get_setting(&cfg, &k)?),
                        None => {
                            for s in config::SETTINGS {
                                println!(
                                    "{} = {}   (default {}; {})",
                                    s.key(),
                                    config::get_setting(&cfg, &s.key())?,
                                    s.default,
                                    s.allowed
                                );
                            }
                        }
                    }
                }
                ConfigAction::Set { key, value } => {
                    let mut cfg = runner::load_config_at(&path)?;
                    config::set_setting(&mut cfg, &key, &value)?;
                    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                        std::fs::create_dir_all(parent)?;
                    }
                    cfg.save(&path)?;
                    println!(
                        "{key} = {} (saved to {})",
                        config::get_setting(&cfg, &key)?,
                        path.display()
                    );
                }
            }
            Ok(())
        }
        #[cfg(feature = "completions")]
        Commands::Completions { shell } => {
            clap_complete::generate(shell, &mut command(), "etphonehome", &mut std::io::stdout());
            Ok(())
        }
        #[cfg(feature = "completions")]
        Commands::Man => {
            clap_mangen::Man::new(command()).render(&mut std::io::stdout())?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(std::iter::once("etphonehome").chain(args.iter().copied())).unwrap()
    }

    #[test]
    fn cli_definition_is_consistent() {
        // Catches duplicate short flags etc. (the old wifi `--host` used `-h`,
        // colliding with `--help`).
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }

    fn dflt(auto: bool, max: u32) -> config::DefaultSettings {
        config::DefaultSettings {
            auto_reconnect: auto,
            max_retries: max,
            interface: "etph0".into(),
        }
    }

    #[test]
    fn config_default_applies_to_every_connect_command_unless_a_flag_is_given() {
        // Before: only `connect` read [default]; usb/wifi/bluetooth/auto always meant
        // "no reconnect", while the GUI reconnected: one setting, three meanings.
        for args in [
            vec!["usb"],
            vec!["wifi", "--host", "h"],
            vec!["bluetooth", "--address", "a"],
            vec!["auto"],
            vec!["connect", "home"],
        ] {
            let retry = match parse(&args).command {
                Commands::Usb { retry, .. }
                | Commands::Wifi { retry, .. }
                | Commands::Bluetooth { retry, .. }
                | Commands::Auto { retry, .. }
                | Commands::Connect { retry, .. } => retry,
                c => panic!("{:?}", c),
            };
            assert!(policy(&retry, &dflt(true, 5)).reconnect, "{args:?}");
            assert_eq!(policy(&retry, &dflt(true, 5)).max_retries, 5, "{args:?}");
            assert!(!policy(&retry, &dflt(false, 0)).reconnect, "{args:?}");
        }
        match parse(&["usb", "--reconnect", "--max-retries", "3"]).command {
            Commands::Usb { retry, .. } => {
                let p = policy(&retry, &dflt(false, 9));
                assert!(p.reconnect);
                assert_eq!(p.max_retries, 3);
            }
            c => panic!("{:?}", c),
        }
        match parse(&["connect", "home", "--reconnect=false"]).command {
            Commands::Connect { retry, .. } => assert!(!policy(&retry, &dflt(true, 0)).reconnect),
            c => panic!("{:?}", c),
        }
        match parse(&["usb"]).command {
            Commands::Usb { interface, .. } => assert_eq!(interface, None, "config decides"),
            c => panic!("{:?}", c),
        }
    }

    #[test]
    fn readme_command_lines_parse() {
        // Every example in README.md / docs/SETUP.md must be accepted.
        parse(&["usb"]);
        parse(&["usb", "--port", "9999"]);
        parse(&["usb", "--interface", "mytun0"]);
        parse(&["usb", "--reconnect"]);
        parse(&["setup-adb"]);
        parse(&["discover-wifi"]);
        parse(&["discover-ip"]);
        parse(&[
            "wifi",
            "--host",
            "192.168.1.100",
            "--token",
            "AbC123XyZ4567890",
        ]);
        parse(&[
            "wifi",
            "--host",
            "192.168.1.100",
            "--token",
            "XXX",
            "--reconnect",
            "--max-retries",
            "10",
        ]);
        parse(&[
            "bluetooth",
            "--address",
            "AA:BB:CC:DD:EE:FF",
            "--token",
            "AbC123XyZ4567890",
        ]);
        parse(&[
            "save-profile",
            "my-home-wifi",
            "--type",
            "wifi",
            "--host",
            "192.168.1.100",
            "--description",
            "Home WiFi connection",
        ]);
        parse(&[
            "save-profile",
            "my-phone-bt",
            "--type",
            "bluetooth",
            "--address",
            "AA:BB:CC:DD:EE:FF",
        ]);
        // Old spelling still works.
        parse(&["save-profile", "x", "--conn-type", "usb"]);
        parse(&["save-profile", "x", "-t", "usb"]);
        parse(&["list-profiles"]);
        parse(&["connect", "my-home-wifi"]);
        parse(&["delete-profile", "my-home-wifi"]);
        parse(&["--config", "/tmp/x.toml", "list-profiles"]);
    }

    #[test]
    fn router_flags_parse_into_host_integration() {
        match parse(&[
            "wifi",
            "--host",
            "192.168.8.153",
            "-t",
            "tok",
            "--reconnect",
            "--no-routes",
            "--up-script",
            "/lib/netifd/etph-hook",
            "--down-script",
            "/lib/netifd/etph-hook",
            "--status-file",
            "/tmp/etph-cli-test-wan.json",
            "--tun-address",
            "172.31.255.1/30",
        ])
        .command
        {
            Commands::Wifi { net, .. } => {
                assert!(net.no_routes);
                let i = net
                    .integration("wifi", "192.168.8.153:8888", "etph-wan", None)
                    .unwrap();
                assert!(!i.manage_routes);
                assert_eq!(
                    i.up_script.as_deref(),
                    Some(std::path::Path::new("/lib/netifd/etph-hook"))
                );
                assert_eq!(i.tun.peer.to_string(), "172.31.255.2");
                assert!(i.status.is_some());
                let _ = std::fs::remove_file("/tmp/etph-cli-test-wan.json");
            }
            c => panic!("{:?}", c),
        }
        match parse(&["usb", "--adb-serial", "R5CR70PMMQR"]).command {
            Commands::Usb {
                adb_serial, net, ..
            } => {
                assert_eq!(adb_serial.as_deref(), Some("R5CR70PMMQR"));
                let i = net.integration("usb", "x", "etph0", adb_serial).unwrap();
                assert!(i.manage_routes, "desktops keep managing their routes");
                assert_eq!(i.adb_serial.as_deref(), Some("R5CR70PMMQR"));
                assert_eq!(i.tun, TunAddressing::default());
            }
            c => panic!("{:?}", c),
        }
        match parse(&[
            "usb",
            "--tun-address",
            "10.0.0.1/24",
            "--tun-peer",
            "10.9.0.2",
        ])
        .command
        {
            Commands::Usb { net, .. } => {
                assert!(net.integration("usb", "x", "etph0", None).is_err());
            }
            c => panic!("{:?}", c),
        }
        match parse(&["discover-wifi", "--json", "-t", "2"]).command {
            Commands::DiscoverWifi { json, timeout } => assert!(json && timeout == 2),
            c => panic!("{:?}", c),
        }
        parse(&[
            "connect",
            "phone",
            "--no-routes",
            "--status-file",
            "/tmp/x.json",
        ]);
        parse(&["bluetooth", "-a", "Pixel", "--no-routes"]);
        parse(&["adb-fingerprint", "--key", "/etc/etph/.android/adbkey.pub"]);
        parse(&["adb-keygen"]);
        parse(&["usb-list", "--json"]);
        match parse(&["usb", "--native", "--adb-tcp", "127.0.0.1:15556"]).command {
            Commands::Usb {
                native, adb_tcp, ..
            } => {
                assert!(native);
                assert_eq!(adb_tcp.as_deref(), Some("127.0.0.1:15556"));
            }
            c => panic!("{:?}", c),
        }
        match parse(&[
            "auto",
            "--host",
            "192.168.8.153",
            "--no-routes",
            "--reconnect",
        ])
        .command
        {
            Commands::Auto {
                host,
                port,
                wifi_port,
                no_tls,
                ..
            } => {
                assert_eq!(host.as_deref(), Some("192.168.8.153"));
                assert_eq!((port, wifi_port, no_tls), (8888, 8888, false));
            }
            c => panic!("{:?}", c),
        }
        parse(&["auto"]);
    }

    #[test]
    fn wifi_tls_flag_and_token() {
        match parse(&["wifi", "--host", "h", "-t", "tok", "--tls"]).command {
            Commands::Wifi { token, tls, .. } => {
                assert_eq!(token.as_deref(), Some("tok"));
                assert!(tls);
            }
            c => panic!("{:?}", c),
        }
    }

    #[test]
    fn wifi_is_encrypted_unless_no_tls() {
        match parse(&["wifi", "--host", "h", "-t", "tok"]).command {
            Commands::Wifi { tls, no_tls, .. } => assert!(tls || !no_tls),
            c => panic!("{:?}", c),
        }
        match parse(&["wifi", "--host", "h", "-t", "tok", "--no-tls"]).command {
            Commands::Wifi { tls, no_tls, .. } => assert!(!(tls || !no_tls)),
            c => panic!("{:?}", c),
        }
        match parse(&["wifi", "--host", "h", "--no-tls", "--tls"]).command {
            Commands::Wifi { tls, no_tls, .. } => assert!(tls || !no_tls),
            c => panic!("{:?}", c),
        }
    }

    fn all_commands(c: &clap::Command, path: &str, out: &mut Vec<(String, clap::Command)>) {
        for sub in c.get_subcommands().filter(|s| s.get_name() != "help") {
            let p = format!("{path} {}", sub.get_name()).trim().to_string();
            out.push((p.clone(), sub.clone()));
            all_commands(sub, &p, out);
        }
    }

    fn tree() -> Vec<(String, clap::Command)> {
        let mut v = Vec::new();
        all_commands(&command(), "", &mut v);
        v
    }

    #[test]
    fn every_visible_command_is_in_one_group_with_one_plain_line() {
        let root = command();
        for sub in root.get_subcommands().filter(|s| !s.is_hide_set()) {
            let n = sub.get_name();
            if n == "help" {
                continue;
            }
            let groups = GROUPS
                .iter()
                .filter(|(_, names)| names.contains(&n))
                .count();
            assert_eq!(groups, 1, "{n} must be in exactly one group of GROUPS");
            let about = sub.get_about().map(|a| a.to_string()).unwrap_or_default();
            assert!(
                !about.is_empty() && !about.contains('\n') && about.len() <= 62,
                "{n}: {about:?}"
            );
        }
        for (_, names) in GROUPS {
            for n in *names {
                // `completions` only exists in builds with the `completions` feature.
                assert!(
                    root.find_subcommand(n).is_some() || *n == "completions",
                    "{n}"
                );
            }
        }
        let help = root.clone().render_long_help().to_string();
        for g in [
            "Connect:",
            "Saved phones:",
            "Router and service:",
            "Find and fix:",
        ] {
            assert!(help.contains(g), "{g}");
        }
    }

    #[test]
    fn every_leaf_has_an_example_and_commands_with_required_arguments_print_help() {
        for (path, c) in tree() {
            if c.get_subcommands()
                .filter(|s| s.get_name() != "help")
                .count()
                == 0
            {
                let after = c
                    .get_after_help()
                    .map(|a| a.to_string())
                    .unwrap_or_default();
                assert!(after.contains("Example"), "{path} has no example");
            }
            let needs_args = c
                .get_arguments()
                .any(|a| a.is_required_set() && !a.is_global_set())
                || c.is_subcommand_required_set();
            if needs_args {
                assert!(
                    c.is_arg_required_else_help_set(),
                    "{path} needs arguments: print help instead of an error"
                );
            }
        }
    }

    #[test]
    fn help_is_at_most_80_columns_everywhere() {
        let mut all = vec![("etphonehome".to_string(), command())];
        all.extend(tree());
        for (path, c) in all {
            for text in [
                c.clone().render_help().to_string(),
                c.clone().render_long_help().to_string(),
            ] {
                for line in text.lines() {
                    assert!(
                        line.chars().count() <= HELP_WIDTH,
                        "{path}: {} columns: {line}",
                        line.chars().count()
                    );
                }
            }
        }
    }

    #[test]
    fn a_command_without_arguments_shows_help_and_a_typo_gets_a_suggestion() {
        use clap::error::ErrorKind;
        for args in [
            vec![],
            vec!["wifi"],
            vec!["connect"],
            vec!["config"],
            vec!["ctl"],
        ] {
            let e = command()
                .try_get_matches_from(std::iter::once("etphonehome").chain(args.iter().copied()))
                .unwrap_err();
            assert_eq!(
                e.kind(),
                ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand,
                "{args:?}"
            );
            assert_eq!(e.exit_code(), 2);
        }
        let e = command()
            .try_get_matches_from(["etphonehome", "usbb"])
            .unwrap_err();
        assert!(e.to_string().contains("similar"), "{e}");
        let e = command()
            .try_get_matches_from(["etphonehome", "ctl", "statu"])
            .unwrap_err();
        assert!(e.to_string().contains("status"), "{e}");
        // Bare `usb` still runs (all its arguments are optional).
        assert!(command()
            .try_get_matches_from(["etphonehome", "usb"])
            .is_ok());
    }

    #[test]
    fn old_release_commands_still_parse() {
        // ci/old-commands.tsv is generated from the released binary's own --help
        // (ci/gen-old-commands.py): every line it accepted must parse here, too.
        let text = include_str!("../../../ci/old-commands.tsv");
        let mut n = 0;
        for line in text
            .lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        {
            let args: Vec<&str> = line.split_whitespace().collect();
            command()
                .try_get_matches_from(args.iter().copied())
                .unwrap_or_else(|e| panic!("old command no longer parses: {line}\n{e}"));
            n += 1;
        }
        assert!(n >= 100, "{n}");
        for a in ["status", "usb", "disconnect"] {
            parse(&["ctl", a]);
        }
        parse(&["ctl", "connect", "home"]);
    }

    #[test]
    fn new_commands_parse() {
        parse(&["rename-profile", "a", "b"]);
        parse(&["forget-token", "a"]);
        parse(&["config", "get"]);
        parse(&["config", "get", "default.interface"]);
        parse(&["config", "set", "default.auto_reconnect", "false"]);
        assert!(Cli::try_parse_from(["etphonehome", "config", "set", "x"]).is_err());
    }

    #[test]
    fn dump_lists_commands_flags_settings_and_config_keys() {
        let d = dump_commands();
        let subs = d["subcommands"].as_array().unwrap();
        assert!(subs.iter().any(|s| s["name"] == "wifi"));
        assert!(d["settings"].as_array().unwrap().len() == config::SETTINGS.len());
        let keys = d["config_keys"].as_array().unwrap();
        assert!(keys.iter().any(|k| k == "profiles.token"));
        assert!(keys.iter().any(|k| k == "advanced.timeout"));
        assert!(d["args"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["long"] == "config"));
    }

    #[cfg(feature = "completions")]
    #[test]
    fn completions_and_the_man_page_come_from_the_command_tree() {
        for shell in [
            clap_complete::Shell::Bash,
            clap_complete::Shell::Zsh,
            clap_complete::Shell::Fish,
        ] {
            let mut out = Vec::new();
            clap_complete::generate(shell, &mut command(), "etphonehome", &mut out);
            let text = String::from_utf8(out).unwrap();
            for word in [
                "save-profile",
                "forget-token",
                "rename-profile",
                "discover-wifi",
            ] {
                assert!(text.contains(word), "{shell:?} completions lack {word}");
            }
        }
        let mut man = Vec::new();
        clap_mangen::Man::new(command()).render(&mut man).unwrap();
        let man = String::from_utf8(man).unwrap();
        assert!(
            man.contains(".TH etphonehome"),
            "{}",
            &man[..80.min(man.len())]
        );
    }
}
