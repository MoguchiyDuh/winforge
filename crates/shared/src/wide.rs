use std::os::windows::ffi::OsStrExt;
use std::path::Path;

pub fn wide(text: &str) -> Vec<u16> {
    return text.encode_utf16().chain(std::iter::once(0)).collect();
}

pub fn wide_path(path: &Path) -> Vec<u16> {
    return path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
}

pub fn from_wide_nul(data: &[u16]) -> String {
    let len = data.iter().position(|c| *c == 0).unwrap_or(data.len());
    return String::from_utf16_lossy(&data[..len]);
}

pub fn to_wide(value: &str) -> Vec<u16> {
    return wide(value);
}

pub fn ps_quote(text: &str) -> String {
    let mut out = String::from("'");
    for ch in text.chars() {
        if matches!(ch, '\'' | '\u{2018}'..='\u{201b}') {
            out.push(ch);
        }
        out.push(ch);
    }
    out.push('\'');
    return out;
}
