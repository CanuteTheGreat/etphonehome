//! Runs the real `etphonehome` binary.

use etphonehome_common::protocol::{
    capabilities, ErrorCode, ErrorMessage, HandshakeResponse, Message, PROTOCOL_VERSION,
};
use std::io::Write;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output};

fn bin() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_etphonehome"));
    c.env("RUST_LOG", "info").env_remove("SUDO_USER");
    c
}

fn tmp_config(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "etph-cli-{}-{}-{}",
        name,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    d.join("config.toml")
}

fn run(cfg: &PathBuf, args: &[&str]) -> Output {
    bin().arg("--config").arg(cfg).args(args).output().unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}
fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn help_lists_every_documented_subcommand() {
    let o = bin().arg("--help").output().unwrap();
    assert!(o.status.success());
    let s = stdout(&o);
    for cmd in [
        "usb",
        "wifi",
        "bluetooth",
        "setup-adb",
        "discover-ip",
        "discover-wifi",
        "connect",
        "list-profiles",
        "save-profile",
        "delete-profile",
    ] {
        assert!(s.contains(cmd), "--help is missing `{}`:\n{}", cmd, s);
    }
    let o = bin().args(["wifi", "--help"]).output().unwrap();
    assert!(o.status.success(), "wifi --help failed: {}", stderr(&o));
    assert!(stdout(&o).contains("--tls"));
    assert!(stdout(&o).contains("--no-tls"));
    assert!(stdout(&o).contains("--reconnect"));
}

#[test]
fn profile_lifecycle_via_cli() {
    let cfg = tmp_config("lifecycle");
    let o = run(&cfg, &["list-profiles"]);
    assert!(o.status.success());
    assert!(stdout(&o).contains("No saved profiles"));

    // README spelling: --type
    let o = run(
        &cfg,
        &[
            "save-profile",
            "my-home-wifi",
            "--type",
            "wifi",
            "--host",
            "192.168.1.100",
            "--description",
            "Home WiFi connection",
        ],
    );
    assert!(o.status.success(), "{}", stderr(&o));
    let o = run(
        &cfg,
        &[
            "save-profile",
            "my-phone-bt",
            "--type",
            "bluetooth",
            "--address",
            "AA:BB:CC:DD:EE:FF",
        ],
    );
    assert!(o.status.success(), "{}", stderr(&o));

    let o = run(&cfg, &["list-profiles"]);
    let s = stdout(&o);
    assert!(s.contains("my-home-wifi (WiFi)"), "{}", s);
    assert!(s.contains("Home WiFi connection"), "{}", s);
    assert!(s.contains("Host: 192.168.1.100:8888"), "{}", s);
    assert!(s.contains("my-phone-bt (Bluetooth)"), "{}", s);
    assert!(s.contains("Address: AA:BB:CC:DD:EE:FF"), "{}", s);

    // Output goes to stdout even with logging turned down (it used to be
    // emitted through `log::info!`, so RUST_LOG=error printed nothing).
    let o = bin()
        .env("RUST_LOG", "error")
        .arg("--config")
        .arg(&cfg)
        .arg("list-profiles")
        .output()
        .unwrap();
    assert!(stdout(&o).contains("my-home-wifi"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&cfg).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    let o = run(&cfg, &["delete-profile", "my-home-wifi"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let o = run(&cfg, &["delete-profile", "my-home-wifi"]);
    assert!(!o.status.success(), "deleting a missing profile must fail");
    assert!(stderr(&o).contains("not found"));
    let s = stdout(&run(&cfg, &["list-profiles"]));
    assert!(!s.contains("my-home-wifi"));
    assert!(s.contains("my-phone-bt"));
}

#[test]
fn invalid_profiles_are_rejected() {
    let cfg = tmp_config("invalid");
    let o = run(&cfg, &["save-profile", "x", "--type", "serial"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("Invalid connection type"));
    let o = run(&cfg, &["save-profile", "x", "--type", "wifi"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("--host"));
    let o = run(&cfg, &["connect", "nope"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("Profile 'nope' not found"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn env_var_selects_config_file() {
    let cfg = tmp_config("env");
    let o = bin()
        .env("ETPHONEHOME_CONFIG", &cfg)
        .args(["save-profile", "cable", "--type", "usb"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(cfg.exists());
}

/// Minimal Android stand-in on a thread: reads the HandshakeReq and answers
/// like the app does for a wrong token.
fn rejecting_peer() -> (u16, std::thread::JoinHandle<Option<String>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let h = std::thread::spawn(move || {
        let (mut s, _) = l.accept().ok()?;
        let token = match Message::read_from(&mut s).ok()? {
            Message::HandshakeReq(r) => r.token,
            _ => None,
        };
        let mut buf = Vec::new();
        Message::Error(ErrorMessage {
            error_code: ErrorCode::AuthFailed,
            message: "Authentication failed: invalid token".into(),
        })
        .write_to(&mut buf)
        .unwrap();
        s.write_all(&buf).ok()?;
        token
    });
    (port, h)
}

#[test]
fn wrong_token_reports_android_rejection() {
    let (port, peer) = rejecting_peer();
    let o = bin()
        .args([
            "wifi",
            "--host",
            "127.0.0.1",
            "--port",
            &port.to_string(),
            "--token",
            "wrong-token",
            // a plaintext stand-in (TLS is the default)
            "--no-tls",
        ])
        .output()
        .unwrap();
    assert!(!o.status.success());
    let err = stderr(&o);
    assert!(err.contains("invalid token"), "{}", err);
    assert_eq!(peer.join().unwrap().as_deref(), Some("wrong-token"));
}

#[test]
fn wifi_accepts_hostnames() {
    // Handshake succeeds against localhost; without CAP_NET_ADMIN the run
    // then stops at TUN creation, which proves the hostname resolved and
    // the handshake completed.
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let peer = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let _ = Message::read_from(&mut s).unwrap();
        let mut buf = Vec::new();
        Message::HandshakeResp(HandshakeResponse {
            version: PROTOCOL_VERSION,
            capabilities: capabilities::WIFI,
            ip_address: 0x0a000002,
            dns: 0x08080808,
            device_name: None,
        })
        .write_to(&mut buf)
        .unwrap();
        s.write_all(&buf).unwrap();
        std::thread::sleep(std::time::Duration::from_secs(2));
    });
    let o = bin()
        .args([
            "wifi",
            "--host",
            "localhost",
            "--port",
            &port.to_string(),
            "--token",
            "t",
            "--no-tls",
            "--interface",
            "etphclitest0",
            "--reconnect=false",
        ])
        .output()
        .unwrap();
    peer.join().unwrap();
    let err = stderr(&o);
    assert!(err.contains("Handshake successful"), "{}", err);
    if !o.status.success() {
        assert!(err.contains("TUN"), "{}", err);
    }
}

// ---- parity landing (2026-12-29): real binary, real files ----------------------------

/// The example config shipped in the repo, copied to a fresh path.
fn example_config(name: &str) -> PathBuf {
    let cfg = tmp_config(name);
    std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
    std::fs::write(&cfg, include_str!("../../config.example.toml")).unwrap();
    cfg
}

#[test]
fn tokens_belong_to_their_profile_and_survive_saving() {
    let cfg = tmp_config("tokens");
    for (n, h, t) in [("a", "10.9.9.1", "T1111"), ("b", "10.9.9.2", "T2222")] {
        let o = run(
            &cfg,
            &["save-profile", n, "-t", "wifi", "--host", h, "--token", t],
        );
        assert!(o.status.success(), "{}", stderr(&o));
    }
    // A USB profile has no token and must not touch the others.
    let o = run(
        &cfg,
        &["save-profile", "u", "-t", "usb", "--token", "T3333"],
    );
    assert!(o.status.success());
    assert!(
        stdout(&o).contains("needs no pairing token"),
        "{}",
        stdout(&o)
    );
    let text = std::fs::read_to_string(&cfg).unwrap();
    assert!(text.contains("T1111") && text.contains("T2222"), "{text}");
    assert!(!text.contains("T3333"), "{text}");
    // Saving again without --token keeps the token (it used to be reset or lost).
    let o = run(
        &cfg,
        &["save-profile", "a", "-t", "wifi", "--host", "10.9.9.7"],
    );
    assert!(o.status.success());
    let text = std::fs::read_to_string(&cfg).unwrap();
    assert!(
        text.contains("T1111") && text.contains("10.9.9.7"),
        "{text}"
    );
    // Forget it: only that phone loses it.
    let o = run(&cfg, &["forget-token", "a"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let text = std::fs::read_to_string(&cfg).unwrap();
    assert!(!text.contains("T1111") && text.contains("T2222"), "{text}");
    assert!(!run(&cfg, &["forget-token", "nosuch"]).status.success());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&cfg).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn an_old_global_token_is_still_used_by_profiles_without_their_own() {
    // Config written by 0.9.8: [auth] wifi_token, no token on the profile.
    let cfg = tmp_config("oldtoken");
    std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
    std::fs::write(
        &cfg,
        "[auth]\nwifi_token = \"OLDTOKEN\"\ntls_enabled = false\n\n[[profiles]]\nname = \"p\"\ntype = \"wifi\"\nhost = \"127.0.0.1\"\nport = 9\n",
    )
    .unwrap();
    let (port, peer) = rejecting_peer();
    let o = run(
        &cfg,
        &[
            "save-profile",
            "p",
            "-t",
            "wifi",
            "--host",
            "127.0.0.1",
            "--port",
            &port.to_string(),
        ],
    );
    assert!(o.status.success());
    let o = run(&cfg, &["connect", "p", "--reconnect=false"]);
    assert!(!o.status.success());
    assert_eq!(
        peer.join().unwrap().as_deref(),
        Some("OLDTOKEN"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn config_get_and_set_write_the_real_example_file_and_keep_its_phones() {
    let cfg = example_config("config");
    let o = run(&cfg, &["config", "get", "default.interface"]);
    assert_eq!(stdout(&o).trim(), "etph0", "{}", stderr(&o));
    let o = run(&cfg, &["config", "set", "default.interface", "tun9"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(
        stdout(&run(&cfg, &["config", "get", "default.interface"])).trim(),
        "tun9"
    );
    let all = stdout(&run(&cfg, &["config", "get"]));
    for key in [
        "default.auto_reconnect",
        "auth.tls_enabled",
        "advanced.timeout",
        "advanced.debug",
    ] {
        assert!(all.contains(key), "{all}");
    }
    // Not allowed: refused, the file is unchanged, the message names the allowed values.
    let before = std::fs::read_to_string(&cfg).unwrap();
    let o = run(&cfg, &["config", "set", "advanced.timeout", "0"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("seconds, 1 to 600"), "{}", stderr(&o));
    assert_eq!(std::fs::read_to_string(&cfg).unwrap(), before);
    let o = run(&cfg, &["config", "set", "default.interfac", "x"]);
    assert!(stderr(&o).contains("default.interface"), "{}", stderr(&o));
    // The example's phones are still there, with their tokens.
    let list = stdout(&run(&cfg, &["list-profiles"]));
    assert!(
        list.contains("home-wifi") && list.contains("my-phone-bt"),
        "{list}"
    );
    assert!(std::fs::read_to_string(&cfg)
        .unwrap()
        .contains("AbC123XyZ4567890"));
}

#[test]
fn rename_profile_keeps_everything_else() {
    let cfg = example_config("rename");
    let o = run(&cfg, &["rename-profile", "home-wifi", "flat"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let text = std::fs::read_to_string(&cfg).unwrap();
    assert!(
        text.contains("name = \"flat\"") && !text.contains("\"home-wifi\""),
        "{text}"
    );
    assert!(
        text.contains("AbC123XyZ4567890"),
        "the token moves with the phone"
    );
    let o = run(&cfg, &["rename-profile", "flat", "work-wifi"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("already exists"), "{}", stderr(&o));
}

#[test]
fn ad_hoc_commands_use_the_config_defaults_unless_a_flag_is_given() {
    // A closed port: every attempt fails at once. [default] says reconnect, at most 2 tries.
    let closed = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let cfg = tmp_config("adhoc");
    std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
    std::fs::write(
        &cfg,
        "[default]\nauto_reconnect = true\nmax_retries = 2\n[advanced]\ntimeout = 3\n",
    )
    .unwrap();
    let args = [
        "wifi",
        "--host",
        "127.0.0.1",
        "--port",
        &closed.to_string(),
        "--token",
        "t",
        "--no-tls",
    ];
    let o = run(&cfg, &args);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("giving up after 2 connection attempt"),
        "{}",
        stderr(&o)
    );
    // The flag wins for this run.
    let mut off = args.to_vec();
    off.push("--reconnect=false");
    let o = run(&cfg, &off);
    assert!(!o.status.success());
    assert!(!stderr(&o).contains("giving up"), "{}", stderr(&o));
}

#[test]
fn ctl_says_what_to_do_when_the_service_is_down_and_suggests_the_action() {
    let o = bin().args(["ctl", "status"]).output().unwrap();
    assert!(!o.status.success());
    let err = stderr(&o);
    assert!(
        err.contains("ETPH service is not running") && err.contains("sudo"),
        "{err}"
    );
    let o = bin().args(["ctl", "statu"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
    let err = stderr(&o);
    assert!(
        err.contains("status") && err.contains("possible values"),
        "{err}"
    );
}

#[test]
fn a_command_without_its_arguments_prints_its_help() {
    for args in [
        vec![],
        vec!["wifi"],
        vec!["connect"],
        vec!["save-profile"],
        vec!["config"],
    ] {
        let o = bin().args(&args).output().unwrap();
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        let all = format!("{}{}", stdout(&o), stderr(&o));
        assert!(all.contains("Usage:"), "{args:?}: {all}");
    }
    let o = bin().arg("usbb").output().unwrap();
    assert!(stderr(&o).contains("similar"), "{}", stderr(&o));
}

#[test]
fn completions_and_the_man_page_are_printed() {
    for shell in ["bash", "zsh", "fish"] {
        let o = bin().args(["completions", shell]).output().unwrap();
        assert!(o.status.success(), "{shell}: {}", stderr(&o));
        assert!(stdout(&o).contains("forget-token"), "{shell}");
    }
    let o = bin().arg("man").output().unwrap();
    assert!(o.status.success());
    assert!(stdout(&o).contains(".TH etphonehome"));
}

#[test]
fn debug_in_the_config_turns_the_log_level_up_but_an_explicit_level_wins() {
    let cfg = tmp_config("debug");
    std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
    std::fs::write(&cfg, "[advanced]\ndebug = true\n").unwrap();
    // With a closed port the first attempt logs at debug level only when debug is on.
    let closed = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let go = |level: Option<&str>| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_etphonehome"));
        c.env_remove("RUST_LOG")
            .env_remove("ETPH_LOG")
            .env_remove("SUDO_USER");
        if let Some(l) = level {
            c.env("RUST_LOG", l);
        }
        c.arg("--config").arg(&cfg).args([
            "wifi",
            "--host",
            "127.0.0.1",
            "--port",
            &closed.to_string(),
            "--token",
            "t",
            "--no-tls",
            "--reconnect=false",
        ]);
        stderr(&c.output().unwrap())
    };
    assert!(
        go(None).contains("level=DEBUG"),
        "debug = true must show DEBUG lines"
    );
    assert!(!go(Some("warn")).contains("level=DEBUG"), "RUST_LOG wins");
}
