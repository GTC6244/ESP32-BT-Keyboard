//! Request/response client over a line transport (serial port or mock).

use std::fmt;
use std::io;
use std::time::{Duration, Instant};

use protocol::{
    device::KEY_DELAY_MS, parse_combo, parse_key_name, resolve_alias, text_to_strokes, Combo,
    Command, ProtocolError, Response,
};

/// A line-oriented link to the board.
pub trait Transport: Send {
    /// Sends one line; the transport appends the `\n`.
    fn write_line(&mut self, line: &str) -> io::Result<()>;
    /// Reads one line (without its line ending), waiting until `deadline` at
    /// most. Returns `Ok(None)` on timeout.
    fn read_line(&mut self, deadline: Instant) -> io::Result<Option<String>>;
    /// Discards anything already received (stale log output, late replies).
    fn clear_input(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<T: Transport + ?Sized> Transport for Box<T> {
    fn write_line(&mut self, line: &str) -> io::Result<()> {
        (**self).write_line(line)
    }
    fn read_line(&mut self, deadline: Instant) -> io::Result<Option<String>> {
        (**self).read_line(deadline)
    }
    fn clear_input(&mut self) -> io::Result<()> {
        (**self).clear_input()
    }
}

/// Max characters per `TYPE` line. Escaping at most doubles this, which stays
/// well under the firmware's line limit.
pub const TYPE_CHUNK_CHARS: usize = 200;

/// Extra reply time allowed per key stroke on top of the base timeout
/// (press + release delays on the board, plus BLE slack).
const PER_STROKE_ALLOWANCE: Duration = Duration::from_millis(2 * KEY_DELAY_MS as u64 + 20);

#[derive(Debug)]
pub enum ClientError {
    /// The board replied `@ERR <msg>`.
    Device(String),
    /// No `@` reply line arrived in time.
    Timeout {
        command: String,
        after: Duration,
    },
    /// Input rejected locally before anything was sent.
    Invalid(ProtocolError),
    Io(io::Error),
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClientError::Device(msg) => write!(f, "device error: {msg}"),
            ClientError::Timeout { command, after } => write!(
                f,
                "timed out after {:.1}s waiting for a reply to {command}",
                after.as_secs_f64()
            ),
            ClientError::Invalid(e) => write!(f, "{e}"),
            ClientError::Io(e) => write!(f, "serial I/O error: {e}"),
        }
    }
}

impl std::error::Error for ClientError {}

impl From<io::Error> for ClientError {
    fn from(e: io::Error) -> Self {
        ClientError::Io(e)
    }
}

impl From<ProtocolError> for ClientError {
    fn from(e: ProtocolError) -> Self {
        ClientError::Invalid(e)
    }
}

impl ClientError {
    /// True when the link itself may be broken (worth reopening the port).
    pub fn is_link_error(&self) -> bool {
        matches!(self, ClientError::Io(_) | ClientError::Timeout { .. })
    }
}

pub struct Client<T> {
    transport: T,
    timeout: Duration,
}

impl<T: Transport> Client<T> {
    pub fn new(transport: T, timeout: Duration) -> Self {
        Self { transport, timeout }
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    /// Sends a command and waits for its `@OK`/`@ERR` reply, skipping any
    /// other lines (ESP-IDF logs, boot messages). `strokes` extends the
    /// timeout for commands that type.
    pub fn request(&mut self, cmd: &Command, strokes: usize) -> Result<String, ClientError> {
        let line = cmd.encode();
        let verb = line.split(' ').next().unwrap_or_default().to_string();
        let wait = self.timeout + PER_STROKE_ALLOWANCE * strokes as u32;
        self.transport.clear_input()?;
        self.transport.write_line(&line)?;
        let deadline = Instant::now() + wait;
        loop {
            match self.transport.read_line(deadline)? {
                None => {
                    return Err(ClientError::Timeout {
                        command: verb,
                        after: wait,
                    })
                }
                Some(reply) => match Response::parse(&reply) {
                    // A late reply to an earlier command (one that timed out
                    // while the board was still typing): not ours, skip it.
                    Some(Response::Ok(msg)) if !cmd.is_ok_reply(&msg) => continue,
                    Some(Response::Ok(msg)) => return Ok(msg),
                    Some(Response::Err(msg)) => return Err(ClientError::Device(msg)),
                    None => continue,
                },
            }
        }
    }

    pub fn ping(&mut self) -> Result<String, ClientError> {
        self.request(&Command::Ping, 0)
    }

    pub fn status(&mut self) -> Result<String, ClientError> {
        self.request(&Command::Status, 0)
    }

    pub fn release(&mut self) -> Result<String, ClientError> {
        self.request(&Command::Release, 0)
    }

    /// Types text, split into several `TYPE` lines if long. The whole text is
    /// checked against the US layout first so nothing is typed if any
    /// character is unmappable.
    pub fn type_text(&mut self, text: &str) -> Result<String, ClientError> {
        let total = text_to_strokes(text)?.len();
        let chars: Vec<char> = text.chars().collect();
        let mut typed = 0usize;
        for chunk in chars.chunks(TYPE_CHUNK_CHARS) {
            let chunk: String = chunk.iter().collect();
            let n = chunk.chars().count();
            match self.request(&Command::Type(chunk), n) {
                Ok(_) => typed += n,
                Err(ClientError::Device(msg)) if typed > 0 => {
                    return Err(ClientError::Device(format!(
                        "{msg} (after typing {typed} of {total} chars)"
                    )))
                }
                Err(e) => return Err(e),
            }
        }
        Ok(format!("typed {typed}"))
    }

    pub fn key(&mut self, name: &str) -> Result<String, ClientError> {
        let key = parse_key_name(name)?;
        self.request(&Command::Key(key), 1)
    }

    pub fn combo(&mut self, spec: &str) -> Result<String, ClientError> {
        let combo = parse_combo(spec)?;
        self.send_combo(combo)
    }

    /// Resolves an iOS shortcut alias (e.g. `home`) and sends it as a combo.
    pub fn shortcut(&mut self, alias: &str) -> Result<String, ClientError> {
        let combo = resolve_alias(alias)?;
        self.send_combo(combo)
    }

    fn send_combo(&mut self, combo: Combo) -> Result<String, ClientError> {
        self.request(&Command::Combo(combo), 1)
    }
}

#[cfg(test)]
pub mod mock {
    use super::*;
    use std::collections::VecDeque;

    type Responder = Box<dyn FnMut(&str) -> Vec<String> + Send>;

    /// Scripted transport: each written line is passed to a responder that
    /// returns the lines the "board" sends back. No lines → timeout.
    pub struct MockTransport {
        pub written: Vec<String>,
        pending: VecDeque<String>,
        responder: Responder,
        pub clears: usize,
    }

    impl MockTransport {
        pub fn new(responder: impl FnMut(&str) -> Vec<String> + Send + 'static) -> Self {
            Self {
                written: Vec::new(),
                pending: VecDeque::new(),
                responder: Box::new(responder),
                clears: 0,
            }
        }

        /// A well-behaved board: runs the real protocol handler against a
        /// connected fake HID, with some log noise before each reply.
        pub fn board(connected: bool) -> Self {
            struct FakeHid(bool);
            impl protocol::device::HidBackend for FakeHid {
                fn is_connected(&self) -> bool {
                    self.0
                }
                fn send_report(&mut self, _: u8, _: [u8; 6]) {}
                fn delay_ms(&mut self, _: u32) {}
            }
            let mut hid = FakeHid(connected);
            Self::new(move |line| {
                vec![
                    "W (1234) NimBLE: log noise".to_string(),
                    protocol::device::handle_line(&mut hid, line).encode(),
                ]
            })
        }
    }

    impl Transport for MockTransport {
        fn write_line(&mut self, line: &str) -> io::Result<()> {
            assert!(!line.contains('\n'), "line contains newline: {line:?}");
            self.written.push(line.to_string());
            let replies = (self.responder)(line);
            self.pending.extend(replies);
            Ok(())
        }

        fn read_line(&mut self, _deadline: Instant) -> io::Result<Option<String>> {
            Ok(self.pending.pop_front())
        }

        fn clear_input(&mut self) -> io::Result<()> {
            self.clears += 1;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::mock::MockTransport;
    use super::*;

    fn client(t: MockTransport) -> Client<MockTransport> {
        Client::new(t, Duration::from_millis(50))
    }

    fn lines(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn skips_log_lines_until_reply() {
        let mut c = client(MockTransport::new(|_| {
            lines(&[
                "",
                "ets Jun  8 2016 00:22:57",
                "I (31) boot: ESP-IDF v5.4.5",
                "@SOMETHING else",
                "@OK pong",
                "@OK not read",
            ])
        }));
        assert_eq!(c.ping().unwrap(), "pong");
        assert_eq!(c.transport().written, vec!["PING"]);
        assert_eq!(c.transport().clears, 1);
    }

    #[test]
    fn err_reply_becomes_device_error() {
        let mut c = client(MockTransport::new(|_| {
            lines(&["W (5) x", "@ERR not connected"])
        }));
        match c.key("enter") {
            Err(ClientError::Device(m)) => assert_eq!(m, "not connected"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn no_reply_times_out() {
        let mut c = client(MockTransport::new(|_| lines(&["log only", "more log"])));
        let e = c.status().unwrap_err();
        assert!(
            matches!(e, ClientError::Timeout { ref command, .. } if command == "STATUS"),
            "{e:?}"
        );
        assert!(e.is_link_error());
        assert!(e.to_string().contains("timed out"));
    }

    #[test]
    fn stale_ok_replies_from_earlier_commands_are_skipped() {
        let mut c = client(MockTransport::new(|line| match line {
            "STATUS" => lines(&["@OK typed 200", "@OK pong", "@OK advertising"]),
            "PING" => lines(&["@OK combo cmd+h", "@OK pong"]),
            _ => lines(&["@OK typed 999", "@OK key enter", "@OK typed 2"]),
        }));
        assert_eq!(c.status().unwrap(), "advertising");
        assert_eq!(c.ping().unwrap(), "pong");
        assert_eq!(c.type_text("hi").unwrap(), "typed 2");
    }

    #[test]
    fn crlf_replies_parse() {
        let mut c = client(MockTransport::new(|_| lines(&["@OK connected\r"])));
        assert_eq!(c.status().unwrap(), "connected");
    }

    #[test]
    fn long_text_is_chunked() {
        let text: String = "abcdefghij".repeat(45); // 450 chars
        let mut c = client(MockTransport::board(true));
        assert_eq!(c.type_text(&text).unwrap(), "typed 450");
        let w = &c.transport().written;
        assert_eq!(w.len(), 3);
        let rejoined: String = w.iter().map(|l| l.strip_prefix("TYPE ").unwrap()).collect();
        assert_eq!(rejoined, text);
    }

    #[test]
    fn unmappable_text_is_rejected_before_sending() {
        let mut c = client(MockTransport::board(true));
        let e = c.type_text("naïve").unwrap_err();
        assert!(matches!(
            e,
            ClientError::Invalid(ProtocolError::Unmappable('ï'))
        ));
        assert!(c.transport().written.is_empty());
    }

    #[test]
    fn bad_key_and_combo_are_rejected_before_sending() {
        let mut c = client(MockTransport::board(true));
        assert!(matches!(c.key("bogus"), Err(ClientError::Invalid(_))));
        assert!(matches!(c.combo("space"), Err(ClientError::Invalid(_))));
        assert!(matches!(c.shortcut("lock"), Err(ClientError::Invalid(_))));
        assert!(c.transport().written.is_empty());
    }
}
