//! US-layout key tables: ASCII → HID usage, named keys, modifier combos and
//! iOS shortcut aliases.

use crate::ProtocolError;

/// Left Control modifier bit in the boot keyboard report.
pub const MOD_CTRL: u8 = 0x01;
/// Left Shift modifier bit.
pub const MOD_SHIFT: u8 = 0x02;
/// Left Alt / Option modifier bit.
pub const MOD_ALT: u8 = 0x04;
/// Left GUI / Command modifier bit.
pub const MOD_GUI: u8 = 0x08;

/// One key tap: a modifier byte plus a single HID keyboard usage (page 0x07).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyStroke {
    pub modifiers: u8,
    pub usage: u8,
}

impl KeyStroke {
    pub const fn new(modifiers: u8, usage: u8) -> Self {
        Self { modifiers, usage }
    }
}

const fn plain(usage: u8) -> Option<KeyStroke> {
    Some(KeyStroke::new(0, usage))
}

const fn shifted(usage: u8) -> Option<KeyStroke> {
    Some(KeyStroke::new(MOD_SHIFT, usage))
}

/// Maps a character to the key stroke that types it on a US layout.
///
/// Every printable ASCII character (0x20..=0x7E) is mapped, plus `\n` (Enter)
/// and `\t` (Tab). Everything else returns `None`.
pub fn char_to_stroke(c: char) -> Option<KeyStroke> {
    match c {
        'a'..='z' => plain(0x04 + (c as u8 - b'a')),
        'A'..='Z' => shifted(0x04 + (c as u8 - b'A')),
        '1'..='9' => plain(0x1E + (c as u8 - b'1')),
        '0' => plain(0x27),
        '\n' => plain(0x28),
        '\t' => plain(0x2B),
        ' ' => plain(0x2C),
        '!' => shifted(0x1E),
        '@' => shifted(0x1F),
        '#' => shifted(0x20),
        '$' => shifted(0x21),
        '%' => shifted(0x22),
        '^' => shifted(0x23),
        '&' => shifted(0x24),
        '*' => shifted(0x25),
        '(' => shifted(0x26),
        ')' => shifted(0x27),
        '-' => plain(0x2D),
        '_' => shifted(0x2D),
        '=' => plain(0x2E),
        '+' => shifted(0x2E),
        '[' => plain(0x2F),
        '{' => shifted(0x2F),
        ']' => plain(0x30),
        '}' => shifted(0x30),
        '\\' => plain(0x31),
        '|' => shifted(0x31),
        ';' => plain(0x33),
        ':' => shifted(0x33),
        '\'' => plain(0x34),
        '"' => shifted(0x34),
        '`' => plain(0x35),
        '~' => shifted(0x35),
        ',' => plain(0x36),
        '<' => shifted(0x36),
        '.' => plain(0x37),
        '>' => shifted(0x37),
        '/' => plain(0x38),
        '?' => shifted(0x38),
        _ => None,
    }
}

/// Converts text to key strokes, rejecting the whole string if any character
/// cannot be typed on a US layout. Nothing should be sent when this fails.
pub fn text_to_strokes(text: &str) -> Result<Vec<KeyStroke>, ProtocolError> {
    text.chars()
        .map(|c| char_to_stroke(c).ok_or(ProtocolError::Unmappable(c)))
        .collect()
}

/// Named (non-character) keys, by lowercase name. The first name listed for a
/// usage is its canonical name.
const NAMED_KEYS: &[(&str, u8)] = &[
    ("enter", 0x28),
    ("return", 0x28),
    ("esc", 0x29),
    ("escape", 0x29),
    ("backspace", 0x2A),
    ("tab", 0x2B),
    ("space", 0x2C),
    ("delete", 0x4C),
    ("del", 0x4C),
    ("home", 0x4A),
    ("pageup", 0x4B),
    ("end", 0x4D),
    ("pagedown", 0x4E),
    ("right", 0x4F),
    ("left", 0x50),
    ("down", 0x51),
    ("up", 0x52),
];

/// A key that can be tapped on its own (`KEY`) or as the last part of a
/// combo (`COMBO`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    /// Canonical lowercase name (`enter`, `f5`, `a`, `7`, `,`).
    pub name: String,
    pub stroke: KeyStroke,
}

fn named_key(lower: &str) -> Option<Key> {
    if let Some(&(_, usage)) = NAMED_KEYS.iter().find(|(n, _)| *n == lower) {
        // Canonicalise aliases (return → enter, escape → esc, del → delete).
        let canonical = NAMED_KEYS
            .iter()
            .find(|(_, u)| *u == usage)
            .map(|(n, _)| *n)
            .unwrap_or(lower);
        return Some(Key {
            name: canonical.to_string(),
            stroke: KeyStroke::new(0, usage),
        });
    }
    if let Some(num) = lower.strip_prefix('f') {
        if let Ok(n @ 1..=12) = num.parse::<u8>() {
            // Reject "f01" etc. so names stay canonical.
            if num == n.to_string() {
                return Some(Key {
                    name: lower.to_string(),
                    stroke: KeyStroke::new(0, 0x3A + n - 1),
                });
            }
        }
    }
    None
}

/// Parses a key name for `KEY`: the named keys (`ENTER TAB ESC BACKSPACE
/// DELETE SPACE UP DOWN LEFT RIGHT HOME END PAGEUP PAGEDOWN F1`–`F12`), plus a
/// single letter or digit. Case-insensitive. Letters are always lowercase.
pub fn parse_key_name(name: &str) -> Result<Key, ProtocolError> {
    let lower = name.trim().to_ascii_lowercase();
    if let Some(key) = named_key(&lower) {
        return Ok(key);
    }
    let mut chars = lower.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if c.is_ascii_alphanumeric() {
            let stroke = char_to_stroke(c).expect("alphanumerics are mapped");
            return Ok(Key {
                name: c.to_string(),
                stroke,
            });
        }
    }
    Err(ProtocolError::UnknownKey(name.trim().to_string()))
}

/// Like [`parse_key_name`] but also accepts a single printable punctuation
/// character (for combos such as `cmd+,`). Shifted characters carry their
/// shift in the stroke.
fn parse_combo_key(name: &str) -> Result<Key, ProtocolError> {
    if let Ok(key) = parse_key_name(name) {
        return Ok(key);
    }
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if c.is_ascii_graphic() {
            if let Some(stroke) = char_to_stroke(c) {
                return Ok(Key {
                    name: c.to_string(),
                    stroke,
                });
            }
        }
    }
    Err(ProtocolError::UnknownKey(name.to_string()))
}

/// Modifier names accepted in combos, mapped to their bit.
const MODIFIERS: &[(&str, u8)] = &[
    ("ctrl", MOD_CTRL),
    ("control", MOD_CTRL),
    ("shift", MOD_SHIFT),
    ("alt", MOD_ALT),
    ("opt", MOD_ALT),
    ("option", MOD_ALT),
    ("cmd", MOD_GUI),
    ("command", MOD_GUI),
    ("gui", MOD_GUI),
    ("meta", MOD_GUI),
];

/// Canonical modifier names in the order they are encoded.
const CANONICAL_MODIFIERS: &[(&str, u8)] = &[
    ("ctrl", MOD_CTRL),
    ("shift", MOD_SHIFT),
    ("alt", MOD_ALT),
    ("cmd", MOD_GUI),
];

/// A key pressed together with one or more modifiers, e.g. `cmd+space`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Combo {
    /// Modifiers named explicitly in the combo.
    pub modifiers: u8,
    pub key: Key,
}

impl Combo {
    /// The stroke to send: explicit modifiers plus any shift the key implies.
    pub fn stroke(&self) -> KeyStroke {
        KeyStroke::new(
            self.modifiers | self.key.stroke.modifiers,
            self.key.stroke.usage,
        )
    }

    /// Canonical text form, e.g. `ctrl+shift+a`.
    pub fn spec(&self) -> String {
        let mut out = String::new();
        for (name, bit) in CANONICAL_MODIFIERS {
            if self.modifiers & bit != 0 {
                out.push_str(name);
                out.push('+');
            }
        }
        out.push_str(&self.key.name);
        out
    }
}

/// Parses a combo such as `cmd+space`, `ctrl+shift+a` or `cmd++`.
///
/// Modifiers: `cmd`/`command`/`gui`/`meta`, `ctrl`/`control`,
/// `alt`/`opt`/`option`, `shift`. At least one modifier is required, each at
/// most once, and the key comes last.
pub fn parse_combo(spec: &str) -> Result<Combo, ProtocolError> {
    let trimmed = spec.trim();
    let bad = |why: &str| ProtocolError::BadCombo(format!("{trimmed:?}: {why}"));
    if trimmed.is_empty() {
        return Err(bad("empty"));
    }
    let lower = trimmed.to_ascii_lowercase();
    // A trailing "++" means the key itself is '+'.
    let (mods_part, key_part) = if let Some(rest) = lower.strip_suffix("++") {
        (rest, "+")
    } else {
        match lower.rsplit_once('+') {
            Some((mods, key)) => (mods, key),
            None => return Err(bad("needs at least one modifier, e.g. cmd+space")),
        }
    };
    if key_part.trim().is_empty() {
        return Err(bad("missing key after '+'"));
    }
    if mods_part.trim().is_empty() {
        return Err(bad("needs at least one modifier, e.g. cmd+space"));
    }
    let mut modifiers = 0u8;
    for token in mods_part.split('+') {
        let token = token.trim();
        let bit = MODIFIERS
            .iter()
            .find(|(n, _)| *n == token)
            .map(|(_, b)| *b)
            .ok_or_else(|| {
                if token.is_empty() {
                    bad("empty modifier")
                } else {
                    bad(&format!("unknown modifier {token:?}"))
                }
            })?;
        if modifiers & bit != 0 {
            return Err(bad(&format!("duplicate modifier {token:?}")));
        }
        modifiers |= bit;
    }
    let key =
        parse_combo_key(key_part.trim()).map_err(|_| bad(&format!("unknown key {key_part:?}")))?;
    Ok(Combo { modifiers, key })
}

/// iOS hardware-keyboard shortcut aliases: (alias, combo, description).
///
/// There is deliberately no `lock` alias. iOS has no keyboard-page shortcut that
/// locks the screen; locking needs a Consumer Control usage (e.g. AL Lock /
/// Power), and media/consumer keys are out of scope for this firmware.
pub const IOS_SHORTCUTS: &[(&str, &str, &str)] = &[
    ("home", "cmd+h", "Go to the Home Screen"),
    ("spotlight", "cmd+space", "Open Spotlight search"),
    (
        "search",
        "cmd+space",
        "Open Spotlight search (same as spotlight)",
    ),
    ("app-switcher", "cmd+tab", "Switch to the previous app"),
    ("select-all", "cmd+a", "Select all"),
    ("copy", "cmd+c", "Copy"),
    ("paste", "cmd+v", "Paste"),
    ("cut", "cmd+x", "Cut"),
    ("undo", "cmd+z", "Undo"),
];

/// Resolves an iOS shortcut alias (case-insensitive, `_` accepted for `-`)
/// to its combo.
pub fn resolve_alias(alias: &str) -> Result<Combo, ProtocolError> {
    let norm = alias.trim().to_ascii_lowercase().replace('_', "-");
    IOS_SHORTCUTS
        .iter()
        .find(|(name, _, _)| *name == norm)
        .map(|(_, combo, _)| parse_combo(combo).expect("built-in alias combos are valid"))
        .ok_or_else(|| ProtocolError::UnknownShortcut(alias.trim().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_printable_ascii_char_is_mapped() {
        for b in 0x20u8..=0x7E {
            let c = b as char;
            let s = char_to_stroke(c).unwrap_or_else(|| panic!("{c:?} not mapped"));
            assert!(s.usage != 0, "{c:?} maps to usage 0");
            assert!(s.modifiers == 0 || s.modifiers == MOD_SHIFT, "{c:?}");
        }
    }

    #[test]
    fn printable_ascii_strokes_are_unique() {
        let mut seen = std::collections::HashMap::new();
        for b in 0x20u8..=0x7E {
            let c = b as char;
            let s = char_to_stroke(c).unwrap();
            if let Some(prev) = seen.insert(s, c) {
                panic!("{prev:?} and {c:?} share stroke {s:?}");
            }
        }
    }

    #[test]
    fn ascii_table_matches_us_layout() {
        let cases: &[(char, u8, u8)] = &[
            ('a', 0, 0x04),
            ('z', 0, 0x1D),
            ('A', MOD_SHIFT, 0x04),
            ('Z', MOD_SHIFT, 0x1D),
            ('1', 0, 0x1E),
            ('9', 0, 0x26),
            ('0', 0, 0x27),
            (' ', 0, 0x2C),
            ('!', MOD_SHIFT, 0x1E),
            ('@', MOD_SHIFT, 0x1F),
            (')', MOD_SHIFT, 0x27),
            ('"', MOD_SHIFT, 0x34),
            ('\'', 0, 0x34),
            ('~', MOD_SHIFT, 0x35),
            ('`', 0, 0x35),
            ('?', MOD_SHIFT, 0x38),
            ('|', MOD_SHIFT, 0x31),
            ('\\', 0, 0x31),
            ('\n', 0, 0x28),
            ('\t', 0, 0x2B),
        ];
        for &(c, m, u) in cases {
            assert_eq!(char_to_stroke(c), Some(KeyStroke::new(m, u)), "{c:?}");
        }
    }

    #[test]
    fn unmappable_characters_are_rejected() {
        for c in ['é', '€', '\r', '\u{7f}', '\u{0}', '😀', 'ß'] {
            assert_eq!(char_to_stroke(c), None, "{c:?}");
        }
        assert_eq!(
            text_to_strokes("Hello, wörld"),
            Err(ProtocolError::Unmappable('ö'))
        );
        assert_eq!(text_to_strokes("Hello, World! 123").unwrap().len(), 17);
    }

    #[test]
    fn key_names_are_case_insensitive() {
        for name in ["ENTER", "enter", "Enter", " eNtEr "] {
            let k = parse_key_name(name).unwrap();
            assert_eq!(k.name, "enter");
            assert_eq!(k.stroke, KeyStroke::new(0, 0x28));
        }
        assert_eq!(parse_key_name("RETURN").unwrap().name, "enter");
        assert_eq!(parse_key_name("Escape").unwrap().name, "esc");
        assert_eq!(parse_key_name("PageDown").unwrap().stroke.usage, 0x4E);
        assert_eq!(parse_key_name("DELETE").unwrap().stroke.usage, 0x4C);
        assert_eq!(parse_key_name("backspace").unwrap().stroke.usage, 0x2A);
        assert_eq!(parse_key_name("A").unwrap(), parse_key_name("a").unwrap());
        assert_eq!(parse_key_name("A").unwrap().stroke, KeyStroke::new(0, 0x04));
        assert_eq!(parse_key_name("7").unwrap().stroke.usage, 0x24);
    }

    #[test]
    fn all_spec_key_names_parse() {
        for name in [
            "ENTER",
            "TAB",
            "ESC",
            "BACKSPACE",
            "DELETE",
            "SPACE",
            "UP",
            "DOWN",
            "LEFT",
            "RIGHT",
            "HOME",
            "END",
            "PAGEUP",
            "PAGEDOWN",
        ] {
            parse_key_name(name).unwrap_or_else(|e| panic!("{name}: {e}"));
        }
        for n in 1..=12u8 {
            let k = parse_key_name(&format!("F{n}")).unwrap();
            assert_eq!(k.stroke.usage, 0x3A + n - 1);
        }
    }

    #[test]
    fn bad_key_names_are_rejected() {
        for name in ["", "F0", "F13", "f01", "entr", "ab", "!", "é"] {
            assert!(parse_key_name(name).is_err(), "{name:?} should fail");
        }
    }

    #[test]
    fn combos_parse() {
        let c = parse_combo("cmd+space").unwrap();
        assert_eq!(c.stroke(), KeyStroke::new(MOD_GUI, 0x2C));
        assert_eq!(c.spec(), "cmd+space");

        let c = parse_combo("Ctrl+Shift+A").unwrap();
        assert_eq!(c.stroke(), KeyStroke::new(MOD_CTRL | MOD_SHIFT, 0x04));
        assert_eq!(c.spec(), "ctrl+shift+a");

        // Aliases and canonical ordering.
        let c = parse_combo("meta+opt+control+f4").unwrap();
        assert_eq!(c.modifiers, MOD_GUI | MOD_ALT | MOD_CTRL);
        assert_eq!(c.spec(), "ctrl+alt+cmd+f4");
        assert_eq!(parse_combo("gui+tab").unwrap().spec(), "cmd+tab");
        assert_eq!(parse_combo(" alt + left ").unwrap().spec(), "alt+left");

        // Punctuation keys, including '+' itself; shifted punctuation implies shift.
        assert_eq!(
            parse_combo("cmd+,").unwrap().stroke(),
            KeyStroke::new(MOD_GUI, 0x36)
        );
        let plus = parse_combo("cmd++").unwrap();
        assert_eq!(plus.key.name, "+");
        assert_eq!(plus.stroke(), KeyStroke::new(MOD_GUI | MOD_SHIFT, 0x2E));

        // Round trip through the canonical spec.
        for spec in ["cmd+space", "ctrl+shift+a", "cmd++", "alt+f12", "cmd+/"] {
            let c = parse_combo(spec).unwrap();
            assert_eq!(parse_combo(&c.spec()).unwrap(), c);
        }
    }

    #[test]
    fn bad_combos_are_rejected() {
        for spec in [
            "",
            "space",
            "a",
            "+a",
            "cmd+",
            "cmd++a",
            "hyper+a",
            "cmd+cmd+a",
            "cmd+gui+a",
            "cmd+nokey",
            "cmd+é",
            "cmd+shift",
        ] {
            assert!(
                matches!(parse_combo(spec), Err(ProtocolError::BadCombo(_))),
                "{spec:?} should be rejected, got {:?}",
                parse_combo(spec)
            );
        }
    }

    #[test]
    fn ios_aliases_resolve() {
        let expect = [
            ("home", "cmd+h"),
            ("spotlight", "cmd+space"),
            ("search", "cmd+space"),
            ("app-switcher", "cmd+tab"),
            ("select-all", "cmd+a"),
            ("copy", "cmd+c"),
            ("paste", "cmd+v"),
            ("cut", "cmd+x"),
            ("undo", "cmd+z"),
        ];
        for (alias, combo) in expect {
            assert_eq!(resolve_alias(alias).unwrap().spec(), combo, "{alias}");
        }
        assert_eq!(
            resolve_alias("HOME").unwrap().stroke(),
            KeyStroke::new(MOD_GUI, 0x0B)
        );
        assert_eq!(resolve_alias("app_switcher").unwrap().spec(), "cmd+tab");
        assert_eq!(IOS_SHORTCUTS.len(), expect.len());
    }

    #[test]
    fn unknown_alias_is_rejected() {
        assert_eq!(
            resolve_alias("lock"),
            Err(ProtocolError::UnknownShortcut("lock".into()))
        );
        assert!(resolve_alias("").is_err());
    }
}
