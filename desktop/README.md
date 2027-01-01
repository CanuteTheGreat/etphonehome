# ET Phone Home - Desktop Clients

This directory contains the Rust-based desktop companion applications for ET Phone Home tethering.

## Structure

```
desktop/
├── common/       # Shared library
│   └── src/
│       ├── protocol.rs      # Protocol implementation
│       ├── client.rs        # TCP client for Android connection
│       ├── tun_interface.rs # TUN interface management
│       └── lib.rs           # Library exports
├── linux/        # Linux-specific client
│   └── src/
│       └── main.rs          # Linux main application
├── windows/      # Windows-specific client
│   └── src/
│       └── main.rs          # Windows main application
└── Cargo.toml    # Workspace configuration
```

## Building

### All Platforms

```bash
# Build everything
cargo build --release

# Build specific platform
cargo build --release -p etphonehome-linux
cargo build --release -p etphonehome-windows

# Run tests
cargo test

# Check for errors
cargo check --all
```

### Platform-Specific Notes

**Linux:**
```bash
# Install dependencies (Ubuntu/Debian)
sudo apt-get install build-essential libssl-dev pkg-config

# Build
cargo build --release -p etphonehome-linux

# Binary location
./target/release/etphonehome
```

**Windows:**
```powershell
# Install Rust from rustup.rs
# Then build
cargo build --release -p etphonehome-windows

# Binary location
.\target\release\etphonehome.exe
```

## Usage

### Quick Start

**USB Mode (Recommended):**
```bash
# Linux
sudo ./etphonehome usb

# Windows (as Administrator)
.\etphonehome.exe usb
```

### Command Line Options

This is `etphonehome --help`, copied in by the repository's parity check (`check-parity.py --update`)
(CI fails when it is out of date). `etphonehome COMMAND --help` shows one command with an example.

<!-- BEGIN cli-help -->
```text
Share your phone's internet with this computer

Usage: etphonehome <COMMAND>

Connect:
  usb             Share the phone's internet over a USB cable
  wifi            Share the phone's internet over WiFi
  bluetooth       Share the phone's internet over Bluetooth (Linux)
  connect         Connect to a saved phone

Saved phones:
  list-profiles   List the saved phones
  save-profile    Save a phone, or change a saved one
  rename-profile  Give a saved phone a new name
  delete-profile  Forget a saved phone
  forget-token    Remove the pairing token of a saved phone
  filter-check    Check the traffic filter of a saved phone before connecting
  config          Show or change the default settings

Router and service:
  auto            For routers: USB if a phone is plugged in, else WiFi
  service         Run the background helper the tray app and `ctl` talk to
  ctl             Tell the running helper what to do
  adb-keygen      Make this device's USB debugging key now and print it

Find and fix:
  usb-list        List the phones plugged into this computer
  discover-wifi   Find phones on the WiFi network
  discover-ip     Show the WiFi address of a phone that is plugged in
  setup-adb       Forward a computer port to the phone app by hand
  adb-fingerprint Show the key fingerprint the phone asks you to allow
  completions     Print shell completion code

For every command (before or after its name):
  --config <FILE>  Config file to use (default: $ETPHONEHOME_CONFIG, else
                   your own config folder, also under sudo)
  --router         This computer is a router (OpenWrt sets it; also
                   $ETPH_ROUTER=1). Needs ETPH Pro on the phone

Examples:
  sudo etphonehome usb
  etphonehome wifi --help

Options:
  -h, --help     Print help
  -V, --version  Print version
```
<!-- END cli-help -->

### Shell completions and the manual page

```bash
etphonehome completions bash > ~/.local/share/bash-completion/completions/etphonehome   # or zsh, fish
etphonehome man > etphonehome.1 && man ./etphonehome.1
```

The Linux and FreeBSD packages install both.

### USB Mode

```bash
# Default (port 8888, interface etph0)
sudo etphonehome usb

# Custom port
sudo etphonehome usb --port 9999

# Custom interface name
sudo etphonehome usb --interface mytun
```

### WiFi Mode

```bash
# Connect to Android device. The app shows the address and the token; the token
# goes in $ETPH_TOKEN so that it stays out of `ps`.
export ETPH_TOKEN=AbC123XyZ4567890
sudo -E etphonehome wifi --host 192.168.1.100 --port 8888

# With custom interface
sudo -E etphonehome wifi --host 192.168.1.100 --interface etph1

# Save the phone with its token once, then connect by name
etphonehome save-profile my-phone --type wifi --host 192.168.1.100 --token "$ETPH_TOKEN"
sudo etphonehome connect my-phone
```

### ADB Setup

```bash
# Set up ADB port forwarding
sudo etphonehome setup-adb

# Custom port
sudo etphonehome setup-adb --port 9999
```

## Configuration

### Environment Variables

```bash
# Set log level
export RUST_LOG=debug

# Run with debug logging
RUST_LOG=debug sudo etphonehome usb
```

Log levels: `error`, `warn`, `info`, `debug`, `trace`

### Config File

Profiles, filter rules and the GUI settings (dark mode, auto-reconnect)
live in `~/.config/etphonehome/config.toml` (Windows:
`%APPDATA%\etphonehome\config.toml`; under sudo, the invoking user's).

```bash
# Start from the checked example
cp ../config.example.toml ~/.config/etphonehome/config.toml

# Edit it, then connect with a saved profile
sudo etphonehome connect <profile>

# Or read another file
etphonehome --config /path/to/config.toml list-profiles
```

## Architecture

### Common Library

The `common` crate provides shared functionality:

- **Protocol** (`protocol.rs`):
  - Binary protocol implementation
  - Message serialization/deserialization
  - Type-safe message handling

- **Client** (`client.rs`):
  - TCP connection to Android
  - Handshake implementation
  - Packet send/receive

- **TUN Interface** (`tun_interface.rs`):
  - Virtual network interface creation
  - Packet read/write operations
  - Cross-platform TUN management

### Platform-Specific Binaries

**Linux** (`linux/`):
- Uses standard Linux TUN/TAP
- iptables integration
- systemd service support (future)

**Windows** (`windows/`):
- Uses the Wintun driver (`wintun.dll` next to the executable)
- Windows routing API
- Windows service support (future)

## Dependencies

Main dependencies:

| Crate | Purpose |
|-------|---------|
| `tun` | TUN/TAP interface |
| `tokio` | Async runtime (for future use) |
| `anyhow` | Error handling |
| `log` / `env_logger` | Logging |
| `clap` | CLI argument parsing |

## Development

### Running Tests

```bash
# All tests
cargo test

# Specific package
cargo test -p etphonehome-common

# With output
cargo test -- --nocapture

# Integration tests only
cargo test --test '*'
```

### Code Quality

```bash
# Format code
cargo fmt

# Lint
cargo clippy

# Check without building
cargo check --all
```

### Adding Features

1. Add to `common/src/` for shared code
2. Update `linux/src/main.rs` and `windows/src/main.rs` for platform-specific features
3. Add tests in module's `#[cfg(test)]` section
4. Update this README

## Troubleshooting

### "Failed to create TUN interface"

**Linux:**
```bash
# Load TUN module
sudo modprobe tun

# Verify
lsmod | grep tun
```

**Windows:**
- Put `wintun.dll` (https://www.wintun.net) next to `etphonehome.exe`
- Run as Administrator

### "Permission denied"

Always run with elevated privileges:
- Linux: `sudo`
- Windows: Run as Administrator

### "Connection refused"

1. Verify Android app is running
2. Check ADB forwarding: `adb forward --list`
3. Check firewall settings

### Debug Logging

```bash
# Enable debug logs
RUST_LOG=debug sudo etphonehome usb 2>&1 | tee debug.log

# Even more verbose
RUST_LOG=trace sudo etphonehome usb
```

## Performance

Current implementation uses single-threaded packet forwarding. Future improvements:

- [ ] Multi-threaded packet processing
- [ ] Async I/O with tokio
- [ ] Zero-copy packet forwarding
- [ ] Connection pooling

## Future Features

- [ ] Configuration file support
- [ ] Auto-reconnect
- [ ] Statistics dashboard
- [ ] GUI application
- [ ] systemd/Windows service integration
- [ ] Multiple device support
- [ ] Traffic filtering/routing rules

## Contributing

See [CONTRIBUTING.md](../CONTRIBUTING.md) for development guidelines.

### Code Style

- Follow Rust standard style (`cargo fmt`)
- Pass clippy lints (`cargo clippy`)
- Add tests for new features
- Document public APIs

## License

MIT License - See [LICENSE](../LICENSE) for details.

## Resources

- [Rust Book](https://doc.rust-lang.org/book/)
- [tun-rs Documentation](https://docs.rs/tun/)
- [Tokio Documentation](https://tokio.rs/)
- [Project Documentation](../docs/)
