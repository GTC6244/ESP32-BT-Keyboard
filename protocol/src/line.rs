//! Line encoding: commands sent host → board, responses board → host.
//!
//! Every command is one `\n`-terminated line. Every reply is one line starting
//! with `@` (`@OK ...` or `@ERR ...`) so the host can skip ESP-IDF log output
//! that shares the same UART.

use crate::keys::{parse_combo, parse_key_name, Combo, Key};
use crate::ProtocolError;

/// Longest command line (in bytes, without the newline) the firmware accepts.
pub const MAX_LINE_LEN: usize = 1024;

/// Escapes text so it fits on one line: `\` → `\\`, newline → `\n`,
/// tab → `\t`, carriage return → `\r`.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}

/// Reverses [`escape`]. Unknown escapes and a trailing lone `\` are errors.
pub fn unescape(text: &str) -> Result<String, ProtocolError> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(other) => return Err(ProtocolError::BadEscape(format!("\\{other}"))),
            None => return Err(ProtocolError::BadEscape("trailing \\".into())),
        }
    }
    Ok(out)
}

/// A command sent from the host to the board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Ping,
    Status,
    /// Text to type (unescaped).
    Type(String),
    Key(Key),
    Combo(Combo),
    Release,
}

impl Command {
    /// Encodes the command as one line, without the trailing newline.
    pub fn encode(&self) -> String {
        match self {
            Command::Ping => "PING".into(),
            Command::Status => "STATUS".into(),
            Command::Type(text) => format!("TYPE {}", escape(text)),
            Command::Key(key) => format!("KEY {}", key.name.to_ascii_uppercase()),
            Command::Combo(combo) => format!("COMBO {}", combo.spec()),
            Command::Release => "RELEASE".into(),
        }
    }

    /// Whether `msg` is the `@OK` reply the board sends for this command.
    ///
    /// Every `@OK` reply is predictable from its command, so the host can tell
    /// a late reply to an earlier (timed-out) command apart from the reply to
    /// the command it just sent.
    pub fn is_ok_reply(&self, msg: &str) -> bool {
        match self {
            Command::Ping => msg == "pong",
            Command::Status => msg == "connected" || msg == "advertising",
            Command::Release => msg == "released",
            Command::Type(text) => msg == format!("typed {}", text.chars().count()),
            Command::Key(key) => msg == format!("key {}", key.name),
            Command::Combo(combo) => msg == format!("combo {}", combo.spec()),
        }
    }

    /// Decodes one line (a trailing `\r`/`\n` is ignored). The verb is
    /// case-insensitive.
    pub fn decode(line: &str) -> Result<Command, ProtocolError> {
        let line = line.trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() {
            return Err(ProtocolError::EmptyLine);
        }
        let (verb, arg) = match line.split_once(' ') {
            Some((verb, arg)) => (verb, Some(arg)),
            None => (line, None),
        };
        let verb_upper = verb.to_ascii_uppercase();
        let no_arg = |cmd: Command| match arg {
            Some(a) if !a.trim().is_empty() => {
                Err(ProtocolError::UnexpectedArgument(verb_upper.clone()))
            }
            _ => Ok(cmd),
        };
        let need_arg = |what: &'static str| match arg {
            Some(a) if !a.trim().is_empty() => Ok(a),
            _ => Err(ProtocolError::MissingArgument(what)),
        };
        match verb_upper.as_str() {
            "PING" => no_arg(Command::Ping),
            "STATUS" => no_arg(Command::Status),
            "RELEASE" => no_arg(Command::Release),
            // Everything after the first space is the text, verbatim.
            "TYPE" => Ok(Command::Type(unescape(arg.unwrap_or(""))?)),
            "KEY" => Ok(Command::Key(parse_key_name(need_arg("key name")?)?)),
            "COMBO" => Ok(Command::Combo(parse_combo(need_arg("combo")?)?)),
            _ => Err(ProtocolError::UnknownCommand(verb.to_string())),
        }
    }
}

/// A reply from the board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Response {
    Ok(String),
    Err(String),
}

impl Response {
    pub fn ok(msg: impl Into<String>) -> Self {
        Response::Ok(msg.into())
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Response::Err(msg.into())
    }

    /// Encodes the reply as one line, without the trailing newline. Any line
    /// breaks in the message are flattened so the reply stays on one line.
    pub fn encode(&self) -> String {
        let (tag, msg) = match self {
            Response::Ok(m) => ("@OK", m),
            Response::Err(m) => ("@ERR", m),
        };
        let msg = msg.replace(['\r', '\n'], " ");
        if msg.is_empty() {
            tag.to_string()
        } else {
            format!("{tag} {msg}")
        }
    }

    /// Parses a line received from the board. Returns `None` for anything that
    /// is not a protocol reply (log output, boot messages, blank lines).
    pub fn parse(line: &str) -> Option<Response> {
        let line = line.trim_end_matches(['\r', '\n']);
        let rest = line.strip_prefix('@')?;
        let (tag, msg) = match rest.split_once(' ') {
            Some((tag, msg)) => (tag, msg),
            None => (rest, ""),
        };
        match tag {
            "OK" => Some(Response::Ok(msg.to_string())),
            "ERR" => Some(Response::Err(msg.to_string())),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{KeyStroke, MOD_GUI};

    #[test]
    fn escape_round_trip() {
        for s in [
            "",
            "plain",
            "Hello, World! 123",
            "line1\nline2\n",
            "tab\there",
            "back\\slash \\n not a newline",
            "\\",
            "\\\\n",
            "cr\r\nlf",
            "  leading and trailing  ",
            "ünïcödé passes through",
        ] {
            let e = escape(s);
            assert!(!e.contains('\n') && !e.contains('\r'), "{e:?}");
            assert_eq!(unescape(&e).unwrap(), s, "{s:?}");
        }
        assert_eq!(escape("a\nb\tc\\d"), "a\\nb\\tc\\\\d");
    }

    #[test]
    fn bad_escapes_are_rejected() {
        assert!(matches!(unescape("\\x"), Err(ProtocolError::BadEscape(_))));
        assert!(matches!(
            unescape("abc\\"),
            Err(ProtocolError::BadEscape(_))
        ));
    }

    #[test]
    fn command_round_trip() {
        let cmds = [
            Command::Ping,
            Command::Status,
            Command::Release,
            Command::Type("Hello, World! 123".into()),
            Command::Type("multi\nline\twith \\ escapes".into()),
            Command::Type("  spaces kept  ".into()),
            Command::Type(String::new()),
            Command::Key(parse_key_name("enter").unwrap()),
            Command::Key(parse_key_name("f5").unwrap()),
            Command::Key(parse_key_name("q").unwrap()),
            Command::Combo(parse_combo("cmd+space").unwrap()),
            Command::Combo(parse_combo("ctrl+shift+a").unwrap()),
            Command::Combo(parse_combo("cmd++").unwrap()),
        ];
        for cmd in cmds {
            let line = cmd.encode();
            assert!(!line.contains('\n'), "{line:?}");
            assert_eq!(Command::decode(&line).unwrap(), cmd, "{line:?}");
            assert_eq!(Command::decode(&format!("{line}\r\n")).unwrap(), cmd);
        }
    }

    #[test]
    fn command_encoding_is_stable() {
        assert_eq!(Command::Ping.encode(), "PING");
        assert_eq!(Command::Type("a\nb".into()).encode(), "TYPE a\\nb");
        assert_eq!(
            Command::Key(parse_key_name("pageup").unwrap()).encode(),
            "KEY PAGEUP"
        );
        assert_eq!(
            Command::Combo(parse_combo("shift+ctrl+A").unwrap()).encode(),
            "COMBO ctrl+shift+a"
        );
    }

    #[test]
    fn decode_is_case_insensitive_and_strict() {
        assert_eq!(Command::decode("ping").unwrap(), Command::Ping);
        assert_eq!(Command::decode("Status\n").unwrap(), Command::Status);
        let Command::Combo(c) = Command::decode("combo CMD+Space").unwrap() else {
            panic!()
        };
        assert_eq!(c.stroke(), KeyStroke::new(MOD_GUI, 0x2C));

        assert_eq!(Command::decode(""), Err(ProtocolError::EmptyLine));
        assert_eq!(Command::decode("  \r\n"), Err(ProtocolError::EmptyLine));
        assert!(matches!(
            Command::decode("JUMP"),
            Err(ProtocolError::UnknownCommand(_))
        ));
        assert!(matches!(
            Command::decode("PING now"),
            Err(ProtocolError::UnexpectedArgument(_))
        ));
        assert!(matches!(
            Command::decode("KEY"),
            Err(ProtocolError::MissingArgument(_))
        ));
        assert!(matches!(
            Command::decode("KEY  "),
            Err(ProtocolError::MissingArgument(_))
        ));
        assert!(matches!(
            Command::decode("KEY nope"),
            Err(ProtocolError::UnknownKey(_))
        ));
        assert!(matches!(
            Command::decode("COMBO"),
            Err(ProtocolError::MissingArgument(_))
        ));
        assert!(matches!(
            Command::decode("COMBO space"),
            Err(ProtocolError::BadCombo(_))
        ));
        assert!(matches!(
            Command::decode("TYPE bad\\q"),
            Err(ProtocolError::BadEscape(_))
        ));
    }

    #[test]
    fn ok_replies_match_their_command() {
        let cases = [
            (Command::Ping, "pong"),
            (Command::Status, "connected"),
            (Command::Status, "advertising"),
            (Command::Release, "released"),
            (Command::Type("Hi!\n".into()), "typed 4"),
            (Command::Type(String::new()), "typed 0"),
            (Command::Key(parse_key_name("ENTER").unwrap()), "key enter"),
            (
                Command::Combo(parse_combo("shift+cmd+A").unwrap()),
                "combo shift+cmd+a",
            ),
        ];
        for (cmd, msg) in &cases {
            assert!(cmd.is_ok_reply(msg), "{cmd:?} / {msg}");
        }
        assert!(!Command::Ping.is_ok_reply("typed 3"));
        assert!(!Command::Status.is_ok_reply("pong"));
        assert!(!Command::Type("abc".into()).is_ok_reply("typed 200"));
        assert!(!Command::Key(parse_key_name("a").unwrap()).is_ok_reply("key enter"));
        assert!(!Command::Combo(parse_combo("cmd+h").unwrap()).is_ok_reply("combo cmd+tab"));
    }

    #[test]
    fn responses_encode_and_parse() {
        assert_eq!(Response::ok("pong").encode(), "@OK pong");
        assert_eq!(
            Response::err("not connected").encode(),
            "@ERR not connected"
        );
        assert_eq!(Response::ok("").encode(), "@OK");
        assert_eq!(Response::err("a\nb").encode(), "@ERR a b");

        assert_eq!(Response::parse("@OK pong\r\n"), Some(Response::ok("pong")));
        assert_eq!(Response::parse("@OK"), Some(Response::ok("")));
        assert_eq!(
            Response::parse("@ERR not connected"),
            Some(Response::err("not connected"))
        );
        for line in [
            "",
            "I (123) boot: ESP-IDF v5.4",
            "W (456) NimBLE: something",
            "ets Jun  8 2016 00:22:57",
            "@",
            "@OKAY",
            "@WHAT is this",
            " @OK leading space",
        ] {
            assert_eq!(Response::parse(line), None, "{line:?}");
        }
    }
}
