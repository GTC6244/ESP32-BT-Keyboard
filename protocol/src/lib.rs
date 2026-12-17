//! Shared protocol for the ESP32 BLE keyboard.
//!
//! - [`line`]: command/response line format and escaping.
//! - [`keys`]: US-layout ASCII → HID usage table, key names, combos, iOS aliases.
//! - [`device`]: board-side command handling over a [`device::HidBackend`].
//!
//! This crate has no dependencies and builds for both the host and the
//! `xtensa-esp32-espidf` firmware target.

pub mod device;
pub mod keys;
pub mod line;

pub use keys::{
    char_to_stroke, parse_combo, parse_key_name, resolve_alias, text_to_strokes, Combo, Key,
    KeyStroke, IOS_SHORTCUTS,
};
pub use line::{escape, unescape, Command, LineAssembler, Response, MAX_LINE_LEN};

use std::fmt;

/// Errors from parsing commands, keys, combos and text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    EmptyLine,
    UnknownCommand(String),
    MissingArgument(&'static str),
    UnexpectedArgument(String),
    BadEscape(String),
    UnknownKey(String),
    BadCombo(String),
    UnknownShortcut(String),
    Unmappable(char),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProtocolError::EmptyLine => write!(f, "empty command"),
            ProtocolError::UnknownCommand(v) => write!(f, "unknown command {v:?}"),
            ProtocolError::MissingArgument(what) => write!(f, "missing {what}"),
            ProtocolError::UnexpectedArgument(v) => write!(f, "{v} takes no argument"),
            ProtocolError::BadEscape(e) => write!(f, "bad escape {e}"),
            ProtocolError::UnknownKey(k) => write!(f, "unknown key {k:?}"),
            ProtocolError::BadCombo(c) => write!(f, "bad combo {c}"),
            ProtocolError::UnknownShortcut(s) => {
                let names: Vec<&str> = IOS_SHORTCUTS.iter().map(|(n, _, _)| *n).collect();
                write!(f, "unknown shortcut {s:?} (known: {})", names.join(", "))
            }
            ProtocolError::Unmappable(c) => {
                write!(f, "cannot type {c:?} (U+{:04X}) on a US layout", *c as u32)
            }
        }
    }
}

impl std::error::Error for ProtocolError {}
