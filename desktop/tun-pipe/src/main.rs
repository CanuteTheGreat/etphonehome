//! `tun-pipe tun-pipe <ifname>`: see the library docs. Started by the phone app under su.
//! `tun-pipe su-serve <socket>` / `tun-pipe su-client <socket> -c <cmd>`: the test-only su
//! bridge (see `su_bridge`) the emulator end-to-end test installs.

const HELP: &str = "\
Root helper of the phone app: carries packets to and from a network adapter.

Usage: tun-pipe <COMMAND>

Used by the phone app:
  tun-pipe <ifname>            Open the network adapter IFNAME and pass packets
                               on stdin and stdout

Tests only:
  su-serve <socket>            Serve a stand-in `su` on a socket
  su-client <socket> -c <cmd>  Run a command through that stand-in `su`

Options:
  -h, --help     Print help
  -V, --version  Print version

Examples:
  tun-pipe tun-pipe tun7
  tun-pipe su-serve /tmp/su.sock
";

/// The command words, for "did you mean".
const COMMANDS: [&str; 3] = ["tun-pipe", "su-serve", "su-client"];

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

fn did_you_mean(word: &str) -> Option<&'static str> {
    COMMANDS.iter().copied().find(|c| distance(c, word) <= 3)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args
        .iter()
        .skip(1)
        .take(2)
        .any(|a| a == "--help" || a == "-h")
    {
        print!("{HELP}");
        return;
    }
    if matches!(args.get(1).map(String::as_str), Some("--version" | "-V")) {
        println!("tun-pipe {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let r = match args.get(1).map(String::as_str) {
        Some("tun-pipe") if args.len() == 3 => run(&args[2]),
        Some("su-serve") if args.len() == 3 => serve(&args[2]),
        Some("su-client") => client(&args[2..]),
        None => {
            eprint!("{HELP}");
            std::process::exit(2);
        }
        Some(other) => {
            eprintln!("error: unrecognized or incomplete command '{other}'");
            if let Some(c) = did_you_mean(other) {
                eprintln!("\\n  tip: a similar command exists: '{c}'");
            }
            eprintln!("\\nFor more information, try '--help'.");
            std::process::exit(2);
        }
    };
    match r {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("tun-pipe: {e}");
            std::process::exit(1);
        }
    }
}

#[cfg(unix)]
fn run(ifname: &str) -> std::io::Result<i32> {
    let tun = tun_pipe::tun::open(ifname)?;
    let tun_w = tun.try_clone()?;
    tun_pipe::pump(tun, tun_w, std::io::stdin(), std::io::stdout())?;
    Ok(0)
}

#[cfg(unix)]
fn serve(sock: &str) -> std::io::Result<i32> {
    tun_pipe::su_bridge::serve(sock).map(|()| 0)
}

#[cfg(unix)]
fn client(args: &[String]) -> std::io::Result<i32> {
    let (Some(sock), Some(i)) = (args.first(), args.iter().position(|a| a == "-c")) else {
        return Err(std::io::Error::other("usage: su-client <socket> -c <cmd>"));
    };
    let Some(cmd) = args.get(i + 1) else {
        return Err(std::io::Error::other("su-client: -c needs a command"));
    };
    tun_pipe::su_bridge::client(
        sock,
        cmd,
        std::io::stdin(),
        &mut std::io::stdout(),
        &mut std::io::stderr(),
    )
}

#[cfg(not(unix))]
fn run(_ifname: &str) -> std::io::Result<i32> {
    Err(std::io::Error::other("tun-pipe needs a unix system"))
}
#[cfg(not(unix))]
fn serve(_s: &str) -> std::io::Result<i32> {
    Err(std::io::Error::other("tun-pipe needs a unix system"))
}
#[cfg(not(unix))]
fn client(_a: &[String]) -> std::io::Result<i32> {
    Err(std::io::Error::other("tun-pipe needs a unix system"))
}

#[cfg(test)]
mod help_tests {
    #[test]
    fn help_text_follows_the_standard() {
        // ci: .forgejo/scripts/check-help.py runs the built program; this keeps the text honest in cargo test.
        assert!(super::HELP.lines().all(|l| l.chars().count() <= 80));
        assert!(super::HELP.contains("Example"));
        assert!(super::HELP.contains("Usage:"));
    }
}
