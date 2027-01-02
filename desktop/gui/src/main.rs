//! ET Phone Home Desktop GUI
//!
//! A graphical interface for the ET Phone Home tethering application.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod components;
mod filter;
mod message;
mod profile_save;
mod style;
mod views;

use app::EtPhoneHomeApp;

const HELP: &str = "\
ET Phone Home desktop app: share your phone's internet with this computer.

Usage: etphonehome-gui [OPTIONS]

Options:
  -h, --help     Print help
  -V, --version  Print version

The window has four pages: Connection (connect, disconnect, connect over USB
without a saved phone), Profiles (saved phones, with their pairing tokens, and
\"Find phones on WiFi\"), Logs and Settings. Settings are saved in the same
config file as the command line uses (`etphonehome config get` shows them).

Environment:
  ETPHONEHOME_CONFIG  Config file to use
  ETPH_LOG, RUST_LOG  Log level: error, warn, info, debug, trace

Example:
  etphonehome-gui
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

/// `--help`, `--version` or a mistyped option (the window is not opened for these).
fn early_exit() -> Option<i32> {
    let arg = std::env::args().nth(1)?;
    match arg.as_str() {
        "--help" | "-h" => {
            print!("{HELP}");
            Some(0)
        }
        "--version" | "-V" => {
            println!("etphonehome-gui {}", env!("CARGO_PKG_VERSION"));
            Some(0)
        }
        other => {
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

fn main() -> iced::Result {
    if let Some(code) = early_exit() {
        std::process::exit(code);
    }
    // On Windows the wgpu/DX12 path panics ("Surface::configure: Invalid surface",
    // DXGI_ERROR_NOT_CURRENTLY_AVAILABLE) on machines without a usable GPU swap chain
    // (VMs, RDP, CI). This form UI needs no GPU, so use iced's software renderer
    // unless the user chose a backend.
    #[cfg(windows)]
    if std::env::var_os("ICED_BACKEND").is_none() {
        std::env::set_var("ICED_BACKEND", "tiny-skia");
    }

    etphonehome_common::logfmt::init("info");

    log::info!("Starting ET Phone Home GUI");

    iced::application(
        EtPhoneHomeApp::new,
        EtPhoneHomeApp::update,
        EtPhoneHomeApp::view,
    )
    .title("ET Phone Home")
    .subscription(EtPhoneHomeApp::subscription)
    .theme(EtPhoneHomeApp::theme)
    .window(iced::window::Settings {
        size: iced::Size::new(800.0, 600.0),
        min_size: Some(iced::Size::new(800.0, 600.0)),
        ..Default::default()
    })
    .run()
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
