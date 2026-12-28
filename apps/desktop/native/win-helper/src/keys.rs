//! Keys and shortcuts for the shared keyboard, in the key codes of Linux (what the phone and the app use).

use std::collections::HashSet;

pub const ESC: u16 = 1;
pub const LCTRL: u16 = 29;
pub const RCTRL: u16 = 97;
pub const LSHIFT: u16 = 42;
pub const RSHIFT: u16 = 54;
pub const LALT: u16 = 56;
pub const RALT: u16 = 100;
const Z: u16 = 44;
const LMETA: u16 = 125;
const RMETA: u16 = 126;

const VK_PAUSE: u32 = 0x13;
const VK_NUMLOCK: u32 = 0x90;

/// The Linux key code of a key (scan code set 1, which Linux' first 88 codes follow); None: not a key we send.
pub fn code_of(vk: u32, scan: u32, extended: bool) -> Option<u16> {
    match vk {
        VK_PAUSE => return Some(119),
        VK_NUMLOCK => return Some(69),
        _ => {}
    }
    if !extended {
        return match scan {
            1..=83 | 86..=88 => Some(scan as u16),
            // Japanese and Brazilian keys
            0x70 => Some(93),
            0x73 => Some(89),
            0x79 => Some(92),
            0x7B => Some(94),
            0x7D => Some(124),
            _ => None,
        };
    }
    Some(match scan {
        0x10 => 165, // previous song
        0x19 => 163, // next song
        0x1C => 96,  // keypad Enter
        0x1D => RCTRL,
        0x20 => 113, // mute
        0x22 => 164, // play, pause
        0x24 => 166, // stop
        0x2E => 114, // volume down
        0x30 => 115, // volume up
        0x35 => 98,  // keypad /
        0x36 => RSHIFT,
        0x37 => 99, // Print Screen
        0x38 => RALT,
        0x47 => 102,
        0x48 => 103,
        0x49 => 104,
        0x4B => 105,
        0x4D => 106,
        0x4F => 107,
        0x50 => 108,
        0x51 => 109,
        0x52 => 110,
        0x53 => 111,
        0x5B => LMETA,
        0x5C => RMETA,
        0x5D => 127,
        _ => return None,
    })
}

pub fn is_modifier(code: u16) -> bool {
    [LCTRL, RCTRL, LSHIFT, RSHIFT, LALT, RALT, LMETA, RMETA].contains(&code)
}

fn mods(name: &str) -> Option<HashSet<u16>> {
    Some(match name {
        "ctrl" => HashSet::from([LCTRL, RCTRL]),
        "shift" => HashSet::from([LSHIFT, RSHIFT]),
        "alt" => HashSet::from([LALT, RALT]),
        "super" => HashSet::from([LMETA, RMETA]),
        _ => return None,
    })
}

/// The shortcuts of the settings page, as a combo.
pub fn preset(name: &str) -> Option<String> {
    Some(match name {
        "superz" => format!("super+{Z}"),
        "ctrlshift" => "ctrl+shift".into(),
        "shifts" => format!("{LSHIFT}+{RSHIFT}"),
        _ => return None,
    })
}

/// ctrl+44 -> [{29, 97}, {44}] (each group: one of its keys must be down); None if not valid.
pub fn parse_combo(spec: &str) -> Option<Vec<HashSet<u16>>> {
    let mut groups = vec![];
    for part in spec.split('+') {
        if let Some(m) = mods(part) {
            groups.push(m);
        } else if !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()) {
            let code: u16 = part.parse().ok().filter(|c| (1..0x100).contains(c))?;
            groups.push(HashSet::from([code]));
        } else {
            return None;
        }
    }
    (2..=3).contains(&groups.len()).then_some(groups)
}

pub fn combo_name(keys: &HashSet<u16>) -> String {
    let mut parts = vec![];
    let mut seen = HashSet::new();
    for name in ["ctrl", "shift", "alt", "super"] {
        let m = mods(name).expect("known names");
        if !keys.is_disjoint(&m) {
            parts.push(name.to_string());
            seen.extend(m);
        }
    }
    let mut rest: Vec<u16> = keys.difference(&seen).copied().collect();
    rest.sort_unstable();
    parts.extend(rest.iter().map(u16::to_string));
    parts.join("+")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_get_their_linux_codes() {
        assert_eq!(code_of(0x41, 0x1E, false), Some(30)); // A
        assert_eq!(code_of(0x1B, 0x01, false), Some(ESC));
        assert_eq!(code_of(0x7B, 0x58, false), Some(88)); // F12
        assert_eq!(code_of(0xE2, 0x56, false), Some(86)); // the key next to left Shift
        assert_eq!(code_of(0x25, 0x4B, true), Some(105)); // Left, not keypad 4
        assert_eq!(code_of(0x64, 0x4B, false), Some(75)); // keypad 4
        assert_eq!(code_of(0x90, 0x45, true), Some(69)); // Num Lock and Pause share a scan code
        assert_eq!(code_of(0x13, 0x45, false), Some(119));
        assert_eq!(code_of(0xA1, 0x36, true), Some(RSHIFT));
        assert_eq!(code_of(0xA2, 0x21D, false), None); // the Ctrl that Windows adds to AltGr
    }

    #[test]
    fn combos_match_the_linux_helper() {
        assert_eq!(parse_combo("super+44").map(|g| g.len()), Some(2));
        for bad in ["ctrl", "ctrl+shift+alt+super", "ctrl+256", "ctrl+x", ""] {
            assert!(parse_combo(bad).is_none(), "{bad}");
        }
        assert_eq!(combo_name(&HashSet::from([RCTRL, LSHIFT, 44])), "ctrl+shift+44");
        assert_eq!(combo_name(&HashSet::from([54, 42])), "shift");
    }
}
