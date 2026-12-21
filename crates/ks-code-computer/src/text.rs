//! Text on its way to a model or a log.

/// Of a label or a title, in signs.
pub const LONGEST_LABEL: usize = 200;

/// A text of the screen on one line and in quotation marks, so that it cannot pass for another line of the answer.
/// Signs that cannot be seen or that turn the order around are written out, as Karya Code does in its questions.
pub fn shown(text: &str, most: usize) -> String {
    let mut out = String::new();
    for (n, c) in text.chars().enumerate() {
        if n == most {
            out.push('…');
            break;
        }
        let hidden = matches!(c as u32, 0xAD | 0x61C | 0x180E | 0x200B | 0x200E..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F | 0xFEFF | 0xE0000..=0xE007F);
        match c {
            '\n' => out.push_str("\\n"),
            '"' | '\\' => out.extend(['\\', c]),
            _ if hidden || c.is_control() => out.extend(c.escape_unicode()),
            _ => out.push(c),
        }
    }
    out
}

pub fn base64(bytes: &[u8]) -> String {
    const SIGNS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for part in bytes.chunks(3) {
        let all = part.iter().fold(0u32, |a, b| a << 8 | u32::from(*b)) << (8 * (3 - part.len()));
        for n in 0..4 {
            out.push(if n <= part.len() { SIGNS[(all >> (18 - 6 * n)) as usize & 63] as char } else { '=' });
        }
    }
    out
}
