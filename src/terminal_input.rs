//! Single-key terminal input for full-screen Lua scripts.

use std::io::{self, IsTerminal};

fn require_terminal() -> io::Result<()> {
    if io::stdin().is_terminal() {
        Ok(())
    } else {
        Err(io::Error::other("key input requires a terminal"))
    }
}

/// Blocks until a key is pressed. Returns a printable character, a key name
/// such as `up`, `f5`, `shift-f6`, `ctrl-x`, or `resize`.
#[cfg(windows)]
pub(crate) fn read_key() -> io::Result<String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, ReadConsoleInputW, SetConsoleMode, ENABLE_PROCESSED_INPUT,
        ENABLE_WINDOW_INPUT, INPUT_RECORD, KEY_EVENT, LEFT_ALT_PRESSED, LEFT_CTRL_PRESSED,
        RIGHT_ALT_PRESSED, RIGHT_CTRL_PRESSED, SHIFT_PRESSED, WINDOW_BUFFER_SIZE_EVENT,
    };

    require_terminal()?;
    let stdin = io::stdin();
    let handle = stdin.as_raw_handle();
    let mut mode = 0;
    // The console handle remains owned by the process.
    if unsafe { GetConsoleMode(handle, &mut mode) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // Deliver Ctrl+C as a key so the caller can restore the screen.
    let raw = (mode & !ENABLE_PROCESSED_INPUT) | ENABLE_WINDOW_INPUT;
    if unsafe { SetConsoleMode(handle, raw) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut high_surrogate = None;
    let result = loop {
        let mut record = std::mem::MaybeUninit::<INPUT_RECORD>::zeroed();
        let mut count = 0;
        if unsafe { ReadConsoleInputW(handle, record.as_mut_ptr(), 1, &mut count) } == 0 {
            break Err(io::Error::last_os_error());
        }
        let record = unsafe { record.assume_init() };
        if u32::from(record.EventType) == WINDOW_BUFFER_SIZE_EVENT {
            break Ok("resize".into());
        }
        if u32::from(record.EventType) != KEY_EVENT {
            continue;
        }
        let key = unsafe { record.Event.KeyEvent };
        if key.bKeyDown == 0 {
            continue;
        }
        let name = match key.wVirtualKeyCode {
            0x08 => "backspace",
            0x09 => "tab",
            0x0d => "enter",
            0x1b => "escape",
            0x21 => "pageup",
            0x22 => "pagedown",
            0x23 => "end",
            0x24 => "home",
            0x25 => "left",
            0x26 => "up",
            0x27 => "right",
            0x28 => "down",
            0x2d => "insert",
            0x2e => "delete",
            code @ 0x70..=0x7b => {
                let modifiers = key.dwControlKeyState
                    & (SHIFT_PRESSED
                        | LEFT_ALT_PRESSED
                        | RIGHT_ALT_PRESSED
                        | LEFT_CTRL_PRESSED
                        | RIGHT_CTRL_PRESSED);
                break Ok(function_key_name(code, modifiers == SHIFT_PRESSED));
            }
            _ => "",
        };
        if !name.is_empty() {
            break Ok(name.into());
        }
        let unit = unsafe { key.uChar.UnicodeChar };
        match unit {
            0 => continue,
            1..=26 => break Ok(format!("ctrl-{}", char::from(b'a' + unit as u8 - 1))),
            0xd800..=0xdbff => high_surrogate = Some(unit),
            _ => {
                let units = high_surrogate.into_iter().chain([unit]);
                break Ok(char::decode_utf16(units)
                    .map(|ch| ch.unwrap_or(char::REPLACEMENT_CHARACTER))
                    .collect());
            }
        }
    };
    if unsafe { SetConsoleMode(handle, mode) } == 0 {
        return Err(io::Error::last_os_error());
    }
    result
}

#[cfg(any(windows, test))]
fn function_key_name(code: u16, shifted: bool) -> String {
    if code == 0x75 && shifted {
        "shift-f6".into()
    } else {
        format!("f{}", code - 0x6f)
    }
}

#[cfg(unix)]
pub(crate) fn read_key() -> io::Result<String> {
    require_terminal()?;
    let mut original = std::mem::MaybeUninit::<libc::termios>::uninit();
    // tcgetattr initializes the structure when it succeeds.
    if unsafe { libc::tcgetattr(libc::STDIN_FILENO, original.as_mut_ptr()) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let original = unsafe { original.assume_init() };
    let mut raw = original;
    raw.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG | libc::IEXTEN);
    raw.c_iflag &= !(libc::IXON | libc::ICRNL);
    raw.c_cc[libc::VMIN] = 1;
    raw.c_cc[libc::VTIME] = 0;
    if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let result = read_unix_key();
    if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &original) } == -1 {
        return Err(io::Error::last_os_error());
    }
    result
}

#[cfg(unix)]
fn read_byte() -> io::Result<u8> {
    let mut byte = 0u8;
    // Read the descriptor directly so no input is held in a userspace buffer.
    match unsafe { libc::read(libc::STDIN_FILENO, (&mut byte as *mut u8).cast(), 1) } {
        1 => Ok(byte),
        0 => Err(io::ErrorKind::UnexpectedEof.into()),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(unix)]
fn input_pending() -> bool {
    let mut descriptor = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    unsafe { libc::poll(&mut descriptor, 1, 50) > 0 }
}

#[cfg(unix)]
fn read_unix_key() -> io::Result<String> {
    let first = read_byte()?;
    Ok(match first {
        b'\t' => "tab".into(),
        b'\r' | b'\n' => "enter".into(),
        8 | 127 => "backspace".into(),
        1..=26 => format!("ctrl-{}", char::from(b'a' + first - 1)),
        27 => {
            let mut sequence = String::new();
            while input_pending() {
                let byte = read_byte()?;
                sequence.push(char::from(byte));
                if sequence.len() > 1 && (byte.is_ascii_alphabetic() || byte == b'~') {
                    break;
                }
            }
            escape_key(&sequence).into()
        }
        _ => {
            let mut bytes = vec![first];
            let length = match first {
                0xc0..=0xdf => 2,
                0xe0..=0xef => 3,
                0xf0..=0xf7 => 4,
                _ => 1,
            };
            while bytes.len() < length {
                bytes.push(read_byte()?);
            }
            String::from_utf8_lossy(&bytes).into_owned()
        }
    })
}

#[cfg(any(unix, test))]
fn escape_key(sequence: &str) -> &'static str {
    match sequence {
        "[A" | "OA" => "up",
        "[B" | "OB" => "down",
        "[C" | "OC" => "right",
        "[D" | "OD" => "left",
        "[H" | "OH" | "[1~" => "home",
        "[F" | "OF" | "[4~" => "end",
        "[2~" => "insert",
        "[3~" => "delete",
        "[5~" => "pageup",
        "[6~" => "pagedown",
        "OP" | "[11~" => "f1",
        "OQ" | "[12~" => "f2",
        "OR" | "[13~" => "f3",
        "OS" | "[14~" => "f4",
        "[15~" => "f5",
        "[17~" => "f6",
        "[17;2~" => "shift-f6",
        "[18~" => "f7",
        "[19~" => "f8",
        "[20~" => "f9",
        "[21~" => "f10",
        "[23~" => "f11",
        "[24~" => "f12",
        _ => "escape",
    }
}

#[cfg(test)]
mod tests {
    use super::{escape_key, function_key_name};

    #[test]
    fn shifted_f6_is_distinct_from_unmodified_f6() {
        assert_eq!(function_key_name(0x75, true), "shift-f6");
        assert_eq!(function_key_name(0x75, false), "f6");
        assert_eq!(function_key_name(0x74, true), "f5");
        assert_eq!(escape_key("[17;2~"), "shift-f6");
        assert_eq!(escape_key("[17~"), "f6");
        assert_eq!(escape_key("[17;3~"), "escape");
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn read_key() -> io::Result<String> {
    Err(io::Error::other(
        "key input is not supported on this platform",
    ))
}
