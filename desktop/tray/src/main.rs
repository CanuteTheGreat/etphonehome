//! ETPH in the macOS menu bar / the Windows notification area.
//!
//! The app itself is unprivileged: it asks the ETPH service (`etphonehome
//! service`, run as root by launchd / as LocalSystem by the Windows service
//! manager) to connect over USB or to a saved profile, to disconnect, and for
//! the session's status, which it shows in the menu and as the icon colour.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(any(target_os = "macos", windows))]
mod app;

const HELP: &str = "\
ETPH tray: your phone's internet from the menu bar or notification area.

Usage: etph-tray [OPTIONS]

Options:
  -h, --help     Print help
  -V, --version  Print version

The app talks to the ETPH service (`etphonehome service`, started for you by
launchd or the Windows service manager). Its menu connects over USB or to a
saved phone, disconnects, and shows what the phone is doing; the icon is green
when connected, amber while it waits, red on an error and grey when idle.

Environment:
  ETPH_LOG, RUST_LOG  Log level: error, warn, info, debug, trace

Example:
  etph-tray
";

/// Edit distance, for "did you mean".
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = (prev + usize::from(ca != *cb))
                .min(row[j] + 1)
                .min(row[j + 1] + 1);
            prev = cur;
        }
    }
    row[b.len()]
}

/// `--help` / `--version` / a mistyped option, on every platform. Returns the exit
/// code when the program should stop.
fn early_exit() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => None,
        Some("--help" | "-h") => {
            print!("{HELP}");
            Some(0)
        }
        Some("--version" | "-V") => {
            println!("etph-tray {}", env!("CARGO_PKG_VERSION"));
            Some(0)
        }
        Some(other) => {
            eprintln!("error: unexpected argument '{other}' found");
            if let Some(c) = ["--help", "--version"]
                .iter()
                .find(|c| distance(c, other) <= 2)
            {
                eprintln!("\n  tip: a similar argument exists: '{c}'");
            }
            eprintln!("\nFor more information, try '--help'.");
            Some(2)
        }
    }
}

#[cfg(any(target_os = "macos", windows))]
fn main() -> anyhow::Result<()> {
    if let Some(code) = early_exit() {
        std::process::exit(code);
    }
    etphonehome_common::logfmt::init("info");
    app::run()
}

#[cfg(not(any(target_os = "macos", windows)))]
fn main() {
    if let Some(code) = early_exit() {
        std::process::exit(code);
    }
    eprintln!(
        "etph-tray is the macOS/Windows app; on Linux use etphonehome-gui or the etphonehome CLI."
    );
    std::process::exit(2);
}

#[cfg(test)]
mod help_tests {
    #[test]
    fn help_text_follows_the_standard() {
        // ci: the help check (check-help.py) runs the built program; this keeps the text honest in cargo test.
        assert!(super::HELP.lines().all(|l| l.chars().count() <= 80));
        assert!(super::HELP.contains("Example"));
        assert!(super::HELP.contains("Usage:"));
    }
}
