//! Command-line interface definition and dispatch.

use std::io::Read;
use std::time::Duration;

use clap::{Parser, Subcommand};

use crate::client::{Client, ClientError, Transport};

const SHORTCUT_HELP: &str = "iOS shortcut aliases:
  home          cmd+h      Home Screen
  spotlight     cmd+space  Spotlight search
  search        cmd+space  Spotlight search
  app-switcher  cmd+tab    previous app
  select-all    cmd+a
  copy          cmd+c
  paste         cmd+v
  cut           cmd+x
  undo          cmd+z
There is no `lock`: iOS has no keyboard shortcut for it (it needs a
consumer-control key, which this firmware does not implement).";

/// Type on a paired iPhone through the ESP32 BLE keyboard.
#[derive(Debug, Parser)]
#[command(name = "bt-kbd", version, about, after_help = SHORTCUT_HELP)]
pub struct Cli {
    /// Serial port of the ESP32 (default: $BT_KBD_PORT, else the first CP210x port).
    #[arg(long, global = true, env = "BT_KBD_PORT")]
    pub port: Option<String>,

    /// Seconds to wait for a reply (typing adds time per character).
    #[arg(long, global = true, default_value = "3", value_parser = parse_timeout)]
    pub timeout: Duration,

    #[command(subcommand)]
    pub command: Cmd,
}

#[derive(Debug, Subcommand, PartialEq, Eq)]
pub enum Cmd {
    /// Check the board is alive (`@OK pong`).
    Ping,
    /// Report `connected` (iPhone linked) or `advertising`.
    Status,
    /// Type text on the US layout. Use `-` to read the text from stdin
    /// (verbatim, including any trailing newline, which presses Enter).
    Type {
        #[arg(allow_hyphen_values = true)]
        text: String,
    },
    /// Tap a named key: enter tab esc backspace delete space up down left
    /// right home end pageup pagedown f1-f12, or a letter/digit.
    Key { name: String },
    /// Press a modifier combo, e.g. cmd+space or ctrl+shift+a.
    /// Modifiers: cmd/gui/meta, ctrl, alt/opt, shift.
    Combo { spec: String },
    /// Send an iOS shortcut by alias (see list below).
    Shortcut { alias: String },
    /// Release all keys.
    Release,
    /// Run a stdio MCP server exposing the keyboard as tools.
    Mcp,
}

/// Upper bound for `--timeout` (one day). Keeps `Instant + timeout` from
/// overflowing and rejects values `Duration` can't represent.
const MAX_TIMEOUT_SECS: f64 = 86_400.0;

fn parse_timeout(s: &str) -> Result<Duration, String> {
    let secs: f64 = s
        .parse()
        .map_err(|_| format!("not a number of seconds: {s:?}"))?;
    if !(secs > 0.0 && secs <= MAX_TIMEOUT_SECS) {
        return Err(format!(
            "timeout must be a positive number of seconds, at most {MAX_TIMEOUT_SECS}"
        ));
    }
    Duration::try_from_secs_f64(secs).map_err(|e| e.to_string())
}

/// Runs one (non-MCP) subcommand against a client. `stdin` is only read for
/// `type -`.
pub fn run<T: Transport>(
    cmd: &Cmd,
    client: &mut Client<T>,
    stdin: &mut dyn Read,
) -> Result<String, ClientError> {
    match cmd {
        Cmd::Ping => client.ping(),
        Cmd::Status => client.status(),
        Cmd::Type { text } if text == "-" => {
            let mut buf = String::new();
            stdin.read_to_string(&mut buf)?;
            client.type_text(&buf)
        }
        Cmd::Type { text } => client.type_text(text),
        Cmd::Key { name } => client.key(name),
        Cmd::Combo { spec } => client.combo(spec),
        Cmd::Shortcut { alias } => client.shortcut(alias),
        Cmd::Release => client.release(),
        Cmd::Mcp => unreachable!("mcp is handled by main"),
    }
}

/// Process exit codes.
pub mod exit {
    pub const OK: i32 = 0;
    /// The board answered `@ERR`.
    pub const DEVICE_ERROR: i32 = 1;
    /// Bad arguments/input, or the serial port could not be opened.
    pub const USAGE: i32 = 2;
    /// No reply in time, or serial I/O failed.
    pub const TIMEOUT: i32 = 3;
}

pub fn exit_code(e: &ClientError) -> i32 {
    match e {
        ClientError::Device(_) => exit::DEVICE_ERROR,
        ClientError::Invalid(_) => exit::USAGE,
        ClientError::Timeout { .. } | ClientError::Io(_) => exit::TIMEOUT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::mock::MockTransport;

    fn parse(args: &[&str]) -> Cli {
        let mut argv = vec!["bt-kbd"];
        argv.extend_from_slice(args);
        Cli::try_parse_from(argv).unwrap_or_else(|e| panic!("{args:?}: {e}"))
    }

    /// Parses args, runs them against a connected mock board and returns the
    /// result plus the lines written to the "serial port".
    fn exec(args: &[&str], stdin: &str) -> (Result<String, ClientError>, Vec<String>) {
        let cli = parse(args);
        let mut client = Client::new(MockTransport::board(true), cli.timeout);
        let res = run(&cli.command, &mut client, &mut stdin.as_bytes());
        (res, client.transport().written.clone())
    }

    #[test]
    fn subcommands_send_expected_lines() {
        let cases: &[(&[&str], &str, &str)] = &[
            (&["ping"], "PING", "pong"),
            (&["status"], "STATUS", "connected"),
            (&["release"], "RELEASE", "released"),
            (
                &["type", "Hello, World! 123"],
                "TYPE Hello, World! 123",
                "typed 17",
            ),
            (&["type", "-leading dash"], "TYPE -leading dash", "typed 13"),
            (&["key", "Enter"], "KEY ENTER", "key enter"),
            (&["key", "F5"], "KEY F5", "key f5"),
            (
                &["combo", "cmd+space"],
                "COMBO cmd+space",
                "combo cmd+space",
            ),
            (
                &["combo", "Shift+Ctrl+A"],
                "COMBO ctrl+shift+a",
                "combo ctrl+shift+a",
            ),
            (&["shortcut", "home"], "COMBO cmd+h", "combo cmd+h"),
            (
                &["shortcut", "app-switcher"],
                "COMBO cmd+tab",
                "combo cmd+tab",
            ),
        ];
        for (args, line, reply) in cases {
            let (res, written) = exec(args, "");
            assert_eq!(res.unwrap(), *reply, "{args:?}");
            assert_eq!(written, vec![line.to_string()], "{args:?}");
        }
    }

    #[test]
    fn type_dash_reads_stdin_verbatim() {
        let (res, written) = exec(&["type", "-"], "line one\nline\ttwo\n");
        assert_eq!(res.unwrap(), "typed 18");
        assert_eq!(written, vec!["TYPE line one\\nline\\ttwo\\n"]);
    }

    #[test]
    fn invalid_input_is_rejected_without_sending() {
        for args in [
            &["type", "café"][..],
            &["key", "nope"],
            &["combo", "cmd+"],
            &["combo", "hyper+a"],
            &["shortcut", "lock"],
        ] {
            let (res, written) = exec(args, "");
            let e = res.unwrap_err();
            assert_eq!(exit_code(&e), exit::USAGE, "{args:?}: {e}");
            assert!(written.is_empty(), "{args:?}");
        }
    }

    #[test]
    fn device_errors_and_timeouts_map_to_exit_codes() {
        let cli = parse(&["key", "enter"]);
        let mut client = Client::new(MockTransport::board(false), cli.timeout);
        let e = run(&cli.command, &mut client, &mut &b""[..]).unwrap_err();
        assert_eq!(e.to_string(), "device error: not connected");
        assert_eq!(exit_code(&e), exit::DEVICE_ERROR);

        let mut client = Client::new(MockTransport::new(|_| vec![]), Duration::from_millis(1));
        let e = run(&Cmd::Ping, &mut client, &mut &b""[..]).unwrap_err();
        assert_eq!(exit_code(&e), exit::TIMEOUT);
    }

    #[test]
    fn global_options() {
        let cli = parse(&["--port", "/dev/x", "--timeout", "0.5", "ping"]);
        assert_eq!(cli.port.as_deref(), Some("/dev/x"));
        assert_eq!(cli.timeout, Duration::from_millis(500));
        assert_eq!(cli.command, Cmd::Ping);
        // Global options are accepted after the subcommand too.
        let cli = parse(&["status", "--timeout", "10"]);
        assert_eq!(cli.timeout, Duration::from_secs(10));
        assert_eq!(parse(&["mcp"]).command, Cmd::Mcp);
        let cli = parse(&["--timeout", "86400", "ping"]);
        assert_eq!(cli.timeout, Duration::from_secs(86_400));
    }

    #[test]
    fn bad_arguments_fail_to_parse() {
        for args in [
            &[][..],
            &["bogus"],
            &["type"],
            &["key"],
            &["--timeout", "0", "ping"],
            &["--timeout", "abc", "ping"],
            &["--timeout", "-1", "ping"],
            &["--timeout", "NaN", "ping"],
            &["--timeout", "inf", "ping"],
            &["--timeout", "1e30", "ping"],
            &["--timeout", "86401", "ping"],
            &["ping", "extra"],
        ] {
            let mut argv = vec!["bt-kbd"];
            argv.extend_from_slice(args);
            assert!(Cli::try_parse_from(argv).is_err(), "{args:?} should fail");
        }
    }
}
