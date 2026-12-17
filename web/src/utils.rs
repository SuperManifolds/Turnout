use std::fmt::Write;

pub fn urlencoding(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            ' ' => result.push('+'),
            c if c.is_alphanumeric() || "-_.~".contains(c) => result.push(c),
            c => { let _ = write!(result, "%{:02X}", c as u32); }
        }
    }
    result
}
