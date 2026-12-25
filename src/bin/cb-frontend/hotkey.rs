use global_hotkey::hotkey::{Code, HotKey, Modifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shortcut {
    pub modifiers: Modifiers,
    pub code: Code,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyConfig {
    pub show: Shortcut,
    pub hide: Shortcut,
    pub voice: Shortcut,
}

impl HotkeyConfig {
    pub fn from_shortcuts(show: &str, hide: &str) -> Result<Self, ParseShortcutError> {
        Ok(Self {
            show: parse_shortcut(show)?,
            hide: parse_shortcut(hide)?,
            voice: parse_shortcut("Ctrl+Alt+C")?,
        })
    }
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        match Self::from_shortcuts("Ctrl+Alt+Z", "Ctrl+Alt+X") {
            Ok(config) => config,
            Err(_) => Self {
                show: Shortcut {
                    modifiers: Modifiers::CONTROL | Modifiers::ALT,
                    code: Code::KeyZ,
                },
                hide: Shortcut {
                    modifiers: Modifiers::CONTROL | Modifiers::ALT,
                    code: Code::KeyX,
                },
                voice: Shortcut {
                    modifiers: Modifiers::CONTROL | Modifiers::ALT,
                    code: Code::KeyC,
                },
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseShortcutError {
    Empty,
    MissingKey,
    UnknownToken(String),
}

impl std::fmt::Display for ParseShortcutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "hotkey is empty"),
            Self::MissingKey => write!(f, "hotkey is missing a key"),
            Self::UnknownToken(token) => write!(f, "unknown hotkey token: {token}"),
        }
    }
}

impl std::error::Error for ParseShortcutError {}

pub fn parse_shortcut(input: &str) -> Result<Shortcut, ParseShortcutError> {
    if input.trim().is_empty() {
        return Err(ParseShortcutError::Empty);
    }

    let tokens: Vec<&str> = input
        .split('+')
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .collect();
    if tokens.is_empty() {
        return Err(ParseShortcutError::UnknownToken(input.trim().to_string()));
    }
    if tokens.iter().all(|token| parse_modifier(token).is_some()) {
        return Err(ParseShortcutError::MissingKey);
    }

    let (key_token, modifier_tokens) = tokens.split_last().ok_or(ParseShortcutError::MissingKey)?;

    let mut modifiers = Modifiers::empty();
    for token in modifier_tokens {
        match parse_modifier(token) {
            Some(modifier) => modifiers |= modifier,
            None => {
                return Err(ParseShortcutError::UnknownToken((*token).to_string()));
            }
        }
    }

    let code = parse_key(key_token)
        .ok_or_else(|| ParseShortcutError::UnknownToken((*key_token).to_string()))?;

    Ok(Shortcut { modifiers, code })
}

pub fn format_shortcut(shortcut: Shortcut) -> String {
    let mut parts = Vec::new();
    if shortcut.modifiers.contains(Modifiers::CONTROL) {
        parts.push("Ctrl");
    }
    if shortcut.modifiers.contains(Modifiers::ALT) {
        parts.push("Alt");
    }
    if shortcut.modifiers.contains(Modifiers::SHIFT) {
        parts.push("Shift");
    }
    if shortcut.modifiers.contains(Modifiers::META) {
        parts.push("Win");
    }
    parts.push(key_label(shortcut.code));
    parts.join("+")
}

pub fn to_hotkey(shortcut: Shortcut) -> HotKey {
    let modifiers = if shortcut.modifiers.is_empty() {
        None
    } else {
        Some(shortcut.modifiers)
    };
    HotKey::new(modifiers, shortcut.code)
}

fn parse_modifier(token: &str) -> Option<Modifiers> {
    match token.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some(Modifiers::CONTROL),
        "alt" | "option" => Some(Modifiers::ALT),
        "shift" => Some(Modifiers::SHIFT),
        "win" | "meta" | "super" | "cmd" | "command" => Some(Modifiers::META),
        _ => None,
    }
}

fn parse_key(token: &str) -> Option<Code> {
    let token = token.to_ascii_lowercase();
    if token.len() == 1 {
        let byte = token.as_bytes()[0];
        return match byte {
            b'a'..=b'z' => Some(letter_code(byte)),
            b'0'..=b'9' => Some(digit_code(byte)),
            _ => None,
        };
    }

    match token.as_str() {
        "esc" | "escape" => Some(Code::Escape),
        "enter" | "return" => Some(Code::Enter),
        "space" => Some(Code::Space),
        "tab" => Some(Code::Tab),
        "backspace" => Some(Code::Backspace),
        "up" => Some(Code::ArrowUp),
        "down" => Some(Code::ArrowDown),
        "left" => Some(Code::ArrowLeft),
        "right" => Some(Code::ArrowRight),
        "f1" => Some(Code::F1),
        "f2" => Some(Code::F2),
        "f3" => Some(Code::F3),
        "f4" => Some(Code::F4),
        "f5" => Some(Code::F5),
        "f6" => Some(Code::F6),
        "f7" => Some(Code::F7),
        "f8" => Some(Code::F8),
        "f9" => Some(Code::F9),
        "f10" => Some(Code::F10),
        "f11" => Some(Code::F11),
        "f12" => Some(Code::F12),
        _ => None,
    }
}

fn letter_code(byte: u8) -> Code {
    match byte {
        b'a' => Code::KeyA,
        b'b' => Code::KeyB,
        b'c' => Code::KeyC,
        b'd' => Code::KeyD,
        b'e' => Code::KeyE,
        b'f' => Code::KeyF,
        b'g' => Code::KeyG,
        b'h' => Code::KeyH,
        b'i' => Code::KeyI,
        b'j' => Code::KeyJ,
        b'k' => Code::KeyK,
        b'l' => Code::KeyL,
        b'm' => Code::KeyM,
        b'n' => Code::KeyN,
        b'o' => Code::KeyO,
        b'p' => Code::KeyP,
        b'q' => Code::KeyQ,
        b'r' => Code::KeyR,
        b's' => Code::KeyS,
        b't' => Code::KeyT,
        b'u' => Code::KeyU,
        b'v' => Code::KeyV,
        b'w' => Code::KeyW,
        b'x' => Code::KeyX,
        b'y' => Code::KeyY,
        b'z' => Code::KeyZ,
        _ => Code::KeyA,
    }
}

fn digit_code(byte: u8) -> Code {
    match byte {
        b'0' => Code::Digit0,
        b'1' => Code::Digit1,
        b'2' => Code::Digit2,
        b'3' => Code::Digit3,
        b'4' => Code::Digit4,
        b'5' => Code::Digit5,
        b'6' => Code::Digit6,
        b'7' => Code::Digit7,
        b'8' => Code::Digit8,
        b'9' => Code::Digit9,
        _ => Code::Digit0,
    }
}

fn key_label(code: Code) -> &'static str {
    match code {
        Code::KeyA => "A",
        Code::KeyB => "B",
        Code::KeyC => "C",
        Code::KeyD => "D",
        Code::KeyE => "E",
        Code::KeyF => "F",
        Code::KeyG => "G",
        Code::KeyH => "H",
        Code::KeyI => "I",
        Code::KeyJ => "J",
        Code::KeyK => "K",
        Code::KeyL => "L",
        Code::KeyM => "M",
        Code::KeyN => "N",
        Code::KeyO => "O",
        Code::KeyP => "P",
        Code::KeyQ => "Q",
        Code::KeyR => "R",
        Code::KeyS => "S",
        Code::KeyT => "T",
        Code::KeyU => "U",
        Code::KeyV => "V",
        Code::KeyW => "W",
        Code::KeyX => "X",
        Code::KeyY => "Y",
        Code::KeyZ => "Z",
        Code::Digit0 => "0",
        Code::Digit1 => "1",
        Code::Digit2 => "2",
        Code::Digit3 => "3",
        Code::Digit4 => "4",
        Code::Digit5 => "5",
        Code::Digit6 => "6",
        Code::Digit7 => "7",
        Code::Digit8 => "8",
        Code::Digit9 => "9",
        Code::Escape => "Esc",
        Code::Enter => "Enter",
        Code::Space => "Space",
        Code::Tab => "Tab",
        Code::Backspace => "Backspace",
        Code::ArrowUp => "Up",
        Code::ArrowDown => "Down",
        Code::ArrowLeft => "Left",
        Code::ArrowRight => "Right",
        Code::F1 => "F1",
        Code::F2 => "F2",
        Code::F3 => "F3",
        Code::F4 => "F4",
        Code::F5 => "F5",
        Code::F6 => "F6",
        Code::F7 => "F7",
        Code::F8 => "F8",
        Code::F9 => "F9",
        Code::F10 => "F10",
        Code::F11 => "F11",
        Code::F12 => "F12",
        _ => "Unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_show_and_hide() {
        let config = HotkeyConfig::default();
        assert_eq!(parse_shortcut("Ctrl+Alt+Z").unwrap(), config.show);
        assert_eq!(parse_shortcut("ctrl+alt+x").unwrap(), config.hide);
        assert_eq!(parse_shortcut("Ctrl+Alt+C").unwrap(), config.voice);
    }

    #[test]
    fn formats_shortcut_in_canonical_order() {
        let shortcut = parse_shortcut("shift+z+alt+ctrl").unwrap_err();
        assert!(matches!(shortcut, ParseShortcutError::UnknownToken(_)));

        let show = parse_shortcut("ctrl+alt+z").unwrap();
        assert_eq!(format_shortcut(show), "Ctrl+Alt+Z");
        assert_eq!(parse_shortcut(&format_shortcut(show)).unwrap(), show);

        let with_win = parse_shortcut("Win+Shift+F5").unwrap();
        assert_eq!(format_shortcut(with_win), "Shift+Win+F5");
    }

    #[test]
    fn maps_string_to_the_same_hotkey_id() {
        let shortcut = parse_shortcut("Ctrl+Alt+Z").unwrap();
        let from_parts = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyZ);
        assert_eq!(to_hotkey(shortcut).id(), from_parts.id());
    }

    #[test]
    fn rejects_empty_missing_and_unknown() {
        assert_eq!(parse_shortcut("  ").unwrap_err(), ParseShortcutError::Empty);
        assert_eq!(
            parse_shortcut("Ctrl+Alt").unwrap_err(),
            ParseShortcutError::MissingKey
        );
        assert_eq!(
            parse_shortcut("Ctrl+Nope").unwrap_err(),
            ParseShortcutError::UnknownToken("Nope".to_string())
        );
    }
}
