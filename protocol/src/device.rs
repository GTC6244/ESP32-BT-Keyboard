//! Board-side command handling, independent of the BLE stack so it can be
//! unit-tested on the host. The firmware implements [`HidBackend`] on top of
//! esp32-nimble and feeds each received line to [`handle_line`].

use crate::keys::{text_to_strokes, KeyStroke};
use crate::line::{Command, Response};

/// Delay after each press and each release report. iOS drops characters when
/// reports arrive faster than roughly one per connection interval.
pub const KEY_DELAY_MS: u32 = 10;

/// What the command handler needs from the keyboard hardware.
pub trait HidBackend {
    /// Whether a host (the iPhone) is connected.
    fn is_connected(&self) -> bool;
    /// Sends an 8-byte boot keyboard input report (modifiers, reserved, keys).
    fn send_report(&mut self, modifiers: u8, keys: [u8; 6]);
    /// Blocks for `ms` milliseconds.
    fn delay_ms(&mut self, ms: u32);
}

fn tap<B: HidBackend>(backend: &mut B, stroke: KeyStroke) {
    backend.send_report(stroke.modifiers, [stroke.usage, 0, 0, 0, 0, 0]);
    backend.delay_ms(KEY_DELAY_MS);
    backend.send_report(0, [0; 6]);
    backend.delay_ms(KEY_DELAY_MS);
}

const NOT_CONNECTED: &str = "not connected";

/// Handles one command line and returns the reply to send back.
pub fn handle_line<B: HidBackend>(backend: &mut B, line: &str) -> Response {
    let cmd = match Command::decode(line) {
        Ok(cmd) => cmd,
        Err(e) => return Response::err(e.to_string()),
    };
    match cmd {
        Command::Ping => Response::ok("pong"),
        Command::Status => Response::ok(if backend.is_connected() {
            "connected"
        } else {
            "advertising"
        }),
        Command::Release => {
            if backend.is_connected() {
                backend.send_report(0, [0; 6]);
            }
            Response::ok("released")
        }
        Command::Type(text) => {
            // Validate everything before sending anything.
            let strokes = match text_to_strokes(&text) {
                Ok(s) => s,
                Err(e) => return Response::err(e.to_string()),
            };
            if !backend.is_connected() {
                return Response::err(NOT_CONNECTED);
            }
            for (i, stroke) in strokes.iter().enumerate() {
                if !backend.is_connected() {
                    return Response::err(format!(
                        "disconnected after {i} of {} chars",
                        strokes.len()
                    ));
                }
                tap(backend, *stroke);
            }
            Response::ok(format!("typed {}", strokes.len()))
        }
        Command::Key(key) => {
            if !backend.is_connected() {
                return Response::err(NOT_CONNECTED);
            }
            tap(backend, key.stroke);
            Response::ok(format!("key {}", key.name))
        }
        Command::Combo(combo) => {
            if !backend.is_connected() {
                return Response::err(NOT_CONNECTED);
            }
            tap(backend, combo.stroke());
            Response::ok(format!("combo {}", combo.spec()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{MOD_GUI, MOD_SHIFT};

    #[derive(Default)]
    struct MockHid {
        connected: bool,
        reports: Vec<(u8, [u8; 6])>,
        delays: u32,
    }

    impl HidBackend for MockHid {
        fn is_connected(&self) -> bool {
            self.connected
        }
        fn send_report(&mut self, modifiers: u8, keys: [u8; 6]) {
            self.reports.push((modifiers, keys));
        }
        fn delay_ms(&mut self, ms: u32) {
            self.delays += ms;
        }
    }

    fn connected() -> MockHid {
        MockHid {
            connected: true,
            ..Default::default()
        }
    }

    const UP: (u8, [u8; 6]) = (0, [0; 6]);

    #[test]
    fn ping_and_status() {
        let mut hid = MockHid::default();
        assert_eq!(handle_line(&mut hid, "PING").encode(), "@OK pong");
        assert_eq!(handle_line(&mut hid, "STATUS").encode(), "@OK advertising");
        hid.connected = true;
        assert_eq!(handle_line(&mut hid, "STATUS").encode(), "@OK connected");
        assert!(hid.reports.is_empty());
    }

    #[test]
    fn type_sends_press_release_pairs_with_pacing() {
        let mut hid = connected();
        assert_eq!(handle_line(&mut hid, "TYPE Hi!\\n").encode(), "@OK typed 4");
        assert_eq!(
            hid.reports,
            vec![
                (MOD_SHIFT, [0x0B, 0, 0, 0, 0, 0]),
                UP,
                (0, [0x0C, 0, 0, 0, 0, 0]),
                UP,
                (MOD_SHIFT, [0x1E, 0, 0, 0, 0, 0]),
                UP,
                (0, [0x28, 0, 0, 0, 0, 0]),
                UP,
            ]
        );
        assert_eq!(hid.delays, 8 * KEY_DELAY_MS);
    }

    #[test]
    fn type_rejects_unmappable_before_sending() {
        let mut hid = connected();
        let r = handle_line(&mut hid, "TYPE café");
        assert!(
            matches!(r, Response::Err(ref m) if m.contains('é')),
            "{r:?}"
        );
        assert!(hid.reports.is_empty());
    }

    #[test]
    fn keyboard_commands_need_a_connection() {
        for line in ["TYPE hi", "KEY ENTER", "COMBO cmd+space"] {
            let mut hid = MockHid::default();
            assert_eq!(
                handle_line(&mut hid, line).encode(),
                "@ERR not connected",
                "{line}"
            );
            assert!(hid.reports.is_empty());
        }
        let mut hid = MockHid::default();
        assert_eq!(handle_line(&mut hid, "RELEASE").encode(), "@OK released");
    }

    #[test]
    fn key_combo_release() {
        let mut hid = connected();
        assert_eq!(handle_line(&mut hid, "KEY enter").encode(), "@OK key enter");
        assert_eq!(
            handle_line(&mut hid, "COMBO cmd+h").encode(),
            "@OK combo cmd+h"
        );
        assert_eq!(handle_line(&mut hid, "RELEASE").encode(), "@OK released");
        assert_eq!(
            hid.reports,
            vec![
                (0, [0x28, 0, 0, 0, 0, 0]),
                UP,
                (MOD_GUI, [0x0B, 0, 0, 0, 0, 0]),
                UP,
                UP,
            ]
        );
    }

    #[test]
    fn ok_replies_are_recognised_by_the_host() {
        let mut hid = connected();
        for line in [
            "PING",
            "STATUS",
            "RELEASE",
            "TYPE Hello, World! 123\\n",
            "TYPE ",
            "KEY return",
            "KEY F5",
            "COMBO shift+cmd+A",
            "COMBO cmd++",
        ] {
            let cmd = Command::decode(line).unwrap();
            match handle_line(&mut hid, line) {
                Response::Ok(msg) => assert!(cmd.is_ok_reply(&msg), "{line:?} -> {msg:?}"),
                r => panic!("{line:?} -> {r:?}"),
            }
        }
        hid.connected = false;
        let Response::Ok(msg) = handle_line(&mut hid, "STATUS") else {
            panic!()
        };
        assert!(Command::Status.is_ok_reply(&msg));
    }

    #[test]
    fn bad_lines_get_err() {
        let mut hid = connected();
        for line in ["", "HELLO", "KEY", "KEY bogus", "COMBO a", "PING extra"] {
            let r = handle_line(&mut hid, line).encode();
            assert!(r.starts_with("@ERR "), "{line:?} -> {r}");
        }
        assert!(hid.reports.is_empty());
    }
}
