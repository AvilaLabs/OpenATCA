//! What a key of the device console's keyboard means.

/// The character of a key press, as the console grammar has it; none for a key it does not use.
pub fn key_ascii(event: oa_display_present::InputEvent, shifted: bool) -> Option<char> {
    if event.kind != oa_display_present::EV_KEY {
        return None;
    }
    let code = event.code;
    let letter = match code {
        16 => 'Q',
        17 => 'W',
        18 => 'E',
        19 => 'R',
        20 => 'T',
        21 => 'Y',
        22 => 'U',
        23 => 'I',
        24 => 'O',
        25 => 'P',
        30 => 'A',
        31 => 'S',
        32 => 'D',
        33 => 'F',
        34 => 'G',
        35 => 'H',
        36 => 'J',
        37 => 'K',
        38 => 'L',
        44 => 'Z',
        45 => 'X',
        46 => 'C',
        47 => 'V',
        48 => 'B',
        49 => 'N',
        50 => 'M',
        _ => {
            return match code {
                57 => Some(' '),
                12 if shifted => Some('_'),
                12 => Some('-'),
                2 => Some('1'),
                3 => Some('2'),
                4 => Some('3'),
                5 => Some('4'),
                6 => Some('5'),
                7 => Some('6'),
                8 => Some('7'),
                9 => Some('8'),
                10 => Some('9'),
                11 => Some('0'),
                _ => None,
            }
        }
    };
    Some(letter)
}

/// A key that keeps an attended console alive: an edge the console does something with.
pub(super) fn usable_key_edge(event: oa_display_present::InputEvent, shift: bool) -> bool {
    event.kind == oa_display_present::EV_KEY
        && ((matches!(event.code, 42 | 54) && event.value == 0)
            || (oa_display_present::input_event_is_action_press(event)
                && (matches!(event.code, 1 | 14 | 28 | 42 | 54)
                    || key_ascii(event, shift).is_some())))
}
