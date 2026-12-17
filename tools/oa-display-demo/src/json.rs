//! The few JSON strings the bridge writes and the two fields it reads. The page is ours and its
//! messages are flat, so this is all the reading there is.

/// `text` as a JSON string, quoted.
pub fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The unsigned number after `"name":` in a flat object.
pub fn field_u64(text: &str, name: &str) -> Option<u64> {
    let at = text.find(&format!("\"{name}\":"))? + name.len() + 3;
    let digits: String = text
        .get(at..)?
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// The string after `"name":` in a flat object, for a value with no escape in it.
pub fn field_str<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let at = text.find(&format!("\"{name}\":\""))? + name.len() + 4;
    let rest = text.get(at..)?;
    rest.get(..rest.find('"')?)
}
