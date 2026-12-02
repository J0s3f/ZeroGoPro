// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! Pure key mapping for the Cardputer Zero TCA8418 keyboard and ordinary
//! Linux evdev keyboards.
//!
//! The Cardputer has no touch screen and no dedicated arrow keys: `F/Z/X/C`
//! are Up/Left/Down/Right, and the Fn/Sym layers emit unusual key codes. This
//! module is platform-independent so the mapping is unit-tested on any host.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Esc,
    Tab,
    BackTab,
    Up,
    Down,
    Left,
    Right,
    Space,
    Backspace,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    Screenshot,
    F(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyEvent {
    pub key: Key,
    pub pressed: bool,
    pub repeat: bool,
}

pub const KEY_ESC: u16 = 1;
pub const KEY_1: u16 = 2;
pub const KEY_0: u16 = 11;
pub const KEY_MINUS: u16 = 12;
pub const KEY_EQUAL: u16 = 13;
pub const KEY_BACKSPACE: u16 = 14;
pub const KEY_TAB: u16 = 15;
pub const KEY_Q: u16 = 16;
pub const KEY_W: u16 = 17;
pub const KEY_E: u16 = 18;
pub const KEY_R: u16 = 19;
pub const KEY_T: u16 = 20;
pub const KEY_Y: u16 = 21;
pub const KEY_U: u16 = 22;
pub const KEY_I: u16 = 23;
pub const KEY_O: u16 = 24;
pub const KEY_P: u16 = 25;
pub const KEY_LEFTBRACE: u16 = 26;
pub const KEY_RIGHTBRACE: u16 = 27;
pub const KEY_ENTER: u16 = 28;
pub const KEY_LEFTCTRL: u16 = 29;
pub const KEY_A: u16 = 30;
pub const KEY_S: u16 = 31;
pub const KEY_D: u16 = 32;
pub const KEY_F: u16 = 33;
pub const KEY_G: u16 = 34;
pub const KEY_H: u16 = 35;
pub const KEY_J: u16 = 36;
pub const KEY_K: u16 = 37;
pub const KEY_L: u16 = 38;
pub const KEY_SEMICOLON: u16 = 39;
pub const KEY_APOSTROPHE: u16 = 40;
pub const KEY_GRAVE: u16 = 41;
pub const KEY_LEFTSHIFT: u16 = 42;
pub const KEY_BACKSLASH: u16 = 43;
pub const KEY_Z: u16 = 44;
pub const KEY_X: u16 = 45;
pub const KEY_C: u16 = 46;
pub const KEY_V: u16 = 47;
pub const KEY_B: u16 = 48;
pub const KEY_N: u16 = 49;
pub const KEY_M: u16 = 50;
pub const KEY_COMMA: u16 = 51;
pub const KEY_DOT: u16 = 52;
pub const KEY_SLASH: u16 = 53;
pub const KEY_RIGHTSHIFT: u16 = 54;
pub const KEY_KPASTERISK: u16 = 55;
pub const KEY_LEFTALT: u16 = 56;
pub const KEY_SPACE: u16 = 57;
pub const KEY_F1: u16 = 59;
pub const KEY_F10: u16 = 68;
pub const KEY_KP7: u16 = 71;
pub const KEY_KP8: u16 = 72;
pub const KEY_KP9: u16 = 73;
pub const KEY_KPMINUS: u16 = 74;
pub const KEY_KP4: u16 = 75;
pub const KEY_KP5: u16 = 76;
pub const KEY_KP6: u16 = 77;
pub const KEY_KPPLUS: u16 = 78;
pub const KEY_KP1: u16 = 79;
pub const KEY_KP2: u16 = 80;
pub const KEY_KP3: u16 = 81;
pub const KEY_KP0: u16 = 82;
pub const KEY_KPDOT: u16 = 83;
pub const KEY_F11: u16 = 87;
pub const KEY_F12: u16 = 88;
pub const KEY_KPENTER: u16 = 96;
pub const KEY_RIGHTCTRL: u16 = 97;
pub const KEY_KPSLASH: u16 = 98;
pub const KEY_SYSRQ: u16 = 99;
pub const KEY_RIGHTALT: u16 = 100;
pub const KEY_HOME: u16 = 102;
pub const KEY_UP: u16 = 103;
pub const KEY_PAGEUP: u16 = 104;
pub const KEY_LEFT: u16 = 105;
pub const KEY_RIGHT: u16 = 106;
pub const KEY_END: u16 = 107;
pub const KEY_DOWN: u16 = 108;
pub const KEY_PAGEDOWN: u16 = 109;
pub const KEY_INSERT: u16 = 110;
pub const KEY_DELETE: u16 = 111;
pub const KEY_HIRAGANA: u16 = 91;
pub const KEY_KATAKANA: u16 = 90;
pub const KEY_KATAKANAHIRAGANA: u16 = 92;
pub const KEY_PRINT: u16 = 210;

pub fn is_modifier(code: u16) -> bool {
    matches!(
        code,
        KEY_LEFTSHIFT | KEY_RIGHTSHIFT | KEY_LEFTCTRL | KEY_RIGHTCTRL | KEY_LEFTALT | KEY_RIGHTALT
    )
}

pub fn is_shift(code: u16) -> bool {
    matches!(code, KEY_LEFTSHIFT | KEY_RIGHTSHIFT)
}

/// Translate an evdev key code. `cardputer` enables the F/Z/X/C arrow layer
/// and the symbol-layer aliases used by the TCA8418 driver.
pub fn map_key(code: u16, shift: bool, cardputer: bool) -> Option<Key> {
    if cardputer {
        match code {
            // Fn + F/Z/X/C is the real arrow layer; plain F/Z/X/C stay
            // letters so SSIDs and passwords can be typed.
            KEY_UP => return Some(Key::Up),
            KEY_DOWN => return Some(Key::Down),
            KEY_LEFT => return Some(Key::Left),
            KEY_RIGHT => return Some(Key::Right),
            KEY_VOLUME_UP => return Some(Key::Up),
            KEY_VOLUME_DOWN => return Some(Key::Down),
            KEY_MUTE | KEY_PLAYPAUSE => return Some(Key::Space),
            KEY_INSERT => return Some(Key::Tab),
            KEY_F12 | KEY_SYSRQ | KEY_PRINT => return Some(Key::Screenshot),
            KEY_HELP => return Some(Key::Char('?')),
            // Symbol layer: the TCA8418 reports numpad/odd codes.
            KEY_KP7 => return Some(Key::Char('-')),
            KEY_KP8 => return Some(Key::Char('+')),
            KEY_HIRAGANA => return Some(Key::Char('.')),
            KEY_KATAKANAHIRAGANA => return Some(Key::Char('.')),
            KEY_KP4 => return Some(Key::Left),
            KEY_KP6 => return Some(Key::Right),
            KEY_KATAKANA => return Some(Key::Char('/')),
            _ => {}
        }
    }

    let letter = match code {
        KEY_A => Some('a'),
        KEY_B => Some('b'),
        KEY_C => Some('c'),
        KEY_D => Some('d'),
        KEY_E => Some('e'),
        KEY_F => Some('f'),
        KEY_G => Some('g'),
        KEY_H => Some('h'),
        KEY_I => Some('i'),
        KEY_J => Some('j'),
        KEY_K => Some('k'),
        KEY_L => Some('l'),
        KEY_M => Some('m'),
        KEY_N => Some('n'),
        KEY_O => Some('o'),
        KEY_P => Some('p'),
        KEY_Q => Some('q'),
        KEY_R => Some('r'),
        KEY_S => Some('s'),
        KEY_T => Some('t'),
        KEY_U => Some('u'),
        KEY_V => Some('v'),
        KEY_W => Some('w'),
        KEY_X => Some('x'),
        KEY_Y => Some('y'),
        KEY_Z => Some('z'),
        _ => None,
    };
    if let Some(letter) = letter {
        return Some(Key::Char(if shift {
            letter.to_ascii_uppercase()
        } else {
            letter
        }));
    }

    if (KEY_1..=KEY_0).contains(&code) && code != KEY_0 {
        let digit = (b'1' + (code - KEY_1) as u8) as char;
        return Some(Key::Char(shift_digit(digit, shift)));
    }
    if code == KEY_0 {
        return Some(Key::Char(if shift { ')' } else { '0' }));
    }

    let (plain, shifted) = match code {
        KEY_MINUS => ('-', '_'),
        KEY_EQUAL => ('=', '+'),
        KEY_LEFTBRACE => ('[', '{'),
        KEY_RIGHTBRACE => (']', '}'),
        KEY_BACKSLASH => ('\\', '|'),
        KEY_SEMICOLON => (';', ':'),
        KEY_APOSTROPHE => ('\'', '"'),
        KEY_GRAVE => ('`', '~'),
        KEY_COMMA => (',', '<'),
        KEY_DOT => ('.', '>'),
        KEY_SLASH => ('/', '?'),
        KEY_KPASTERISK => ('*', '*'),
        KEY_KPMINUS => ('-', '_'),
        KEY_KPPLUS => ('+', '+'),
        KEY_KPDOT => ('.', '.'),
        KEY_KP0 => ('0', '0'),
        KEY_KP1 => ('1', '1'),
        KEY_KP2 => ('2', '2'),
        KEY_KP3 => ('3', '3'),
        KEY_KP4 => ('4', '4'),
        KEY_KP5 => ('5', '5'),
        KEY_KP6 => ('6', '6'),
        KEY_KP7 => ('7', '7'),
        KEY_KP8 => ('8', '8'),
        KEY_KP9 => ('9', '9'),
        KEY_KPSLASH => ('/', '/'),
        _ => ('\0', '\0'),
    };
    if plain != '\0' {
        return Some(Key::Char(if shift { shifted } else { plain }));
    }

    Some(match code {
        KEY_ENTER | KEY_KPENTER => Key::Enter,
        KEY_ESC => Key::Esc,
        KEY_TAB => {
            if shift {
                Key::BackTab
            } else {
                Key::Tab
            }
        }
        KEY_SPACE => Key::Space,
        KEY_BACKSPACE => Key::Backspace,
        KEY_DELETE => Key::Delete,
        KEY_HOME => Key::Home,
        KEY_END => Key::End,
        KEY_PAGEUP => Key::PageUp,
        KEY_PAGEDOWN => Key::PageDown,
        KEY_UP => Key::Up,
        KEY_DOWN => Key::Down,
        KEY_LEFT => Key::Left,
        KEY_RIGHT => Key::Right,
        KEY_F1..=KEY_F10 => Key::F((code - KEY_F1 + 1) as u8),
        KEY_F11 => Key::F(11),
        KEY_F12 => Key::F(12),
        KEY_SYSRQ | KEY_PRINT => Key::Screenshot,
        _ => return None,
    })
}

fn shift_digit(digit: char, shift: bool) -> char {
    if !shift {
        return digit;
    }
    match digit {
        '1' => '!',
        '2' => '@',
        '3' => '#',
        '4' => '$',
        '5' => '%',
        '6' => '^',
        '7' => '&',
        '8' => '*',
        '9' => '(',
        _ => digit,
    }
}

// A few codes used only by the Cardputer Fn layer. Kept private constants so
// the public key list stays platform-neutral.
const KEY_VOLUME_UP: u16 = 115;
const KEY_VOLUME_DOWN: u16 = 114;
const KEY_MUTE: u16 = 113;
const KEY_PLAYPAUSE: u16 = 164;
const KEY_HELP: u16 = 138;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_letters_and_shift() {
        assert_eq!(map_key(KEY_A, false, false), Some(Key::Char('a')));
        assert_eq!(map_key(KEY_A, true, false), Some(Key::Char('A')));
        assert_eq!(map_key(KEY_1, false, false), Some(Key::Char('1')));
        assert_eq!(map_key(KEY_1, true, false), Some(Key::Char('!')));
        assert_eq!(map_key(KEY_DOT, false, false), Some(Key::Char('.')));
    }

    #[test]
    fn maps_cardputer_arrows_and_symbols() {
        // Plain letters must remain typeable: the TCA8418 driver sends these
        // for a normal key press. Arrows come from the Fn layer codes.
        assert_eq!(map_key(KEY_F, false, true), Some(Key::Char('f')));
        assert_eq!(map_key(KEY_Z, false, true), Some(Key::Char('z')));
        assert_eq!(map_key(KEY_X, false, true), Some(Key::Char('x')));
        assert_eq!(map_key(KEY_C, false, true), Some(Key::Char('c')));
        assert_eq!(map_key(KEY_UP, false, true), Some(Key::Up));
        assert_eq!(map_key(KEY_KP7, false, true), Some(Key::Char('-')));
        assert_eq!(map_key(KEY_KP8, false, true), Some(Key::Char('+')));
        assert_eq!(map_key(KEY_HIRAGANA, false, true), Some(Key::Char('.')));
    }

    #[test]
    fn maps_navigation_and_modifiers() {
        assert_eq!(map_key(KEY_ENTER, false, false), Some(Key::Enter));
        assert_eq!(map_key(KEY_TAB, true, false), Some(Key::BackTab));
        assert_eq!(map_key(KEY_SYSRQ, false, false), Some(Key::Screenshot));
        assert_eq!(map_key(KEY_LEFTSHIFT, false, false), None);
        assert_eq!(map_key(12345, false, false), None);
    }
}
