use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::schema::Build;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edition {
    pub index: u32,
    pub name: String,
    pub edition_id: String,
    pub display_name: String,
    pub description: String,
    pub build: Option<Build>,
    pub language: Option<String>,
}

impl Edition {
    pub fn title(&self) -> String {
        if !self.display_name.is_empty() {
            return self.display_name.clone();
        }
        if !self.name.is_empty() {
            return self.name.clone();
        }
        return format!("Edition {}", self.index);
    }

    pub fn label(&self) -> String {
        let name = if !self.display_name.is_empty() {
            self.display_name.as_str()
        } else if !self.name.is_empty() {
            self.name.as_str()
        } else {
            return format!("Edition {}", self.index);
        };
        return format!("{name} (index {})", self.index);
    }
}

struct EditionBuilder {
    index: u32,
    name: String,
    edition_id: String,
    display_name: String,
    description: String,
    build: Option<u32>,
    spbuild: Option<u32>,
    language: Option<String>,
}

impl EditionBuilder {
    fn new(index: u32) -> EditionBuilder {
        return EditionBuilder {
            index,
            name: String::new(),
            edition_id: String::new(),
            display_name: String::new(),
            description: String::new(),
            build: None,
            spbuild: None,
            language: None,
        };
    }

    fn finish(self) -> Edition {
        let display_name = if self.display_name.is_empty() {
            self.name.clone()
        } else {
            self.display_name
        };
        let name = if self.name.is_empty() {
            display_name.clone()
        } else {
            self.name
        };
        let build = self.build.map(|number| Build {
            number,
            ubr: self.spbuild.unwrap_or(0),
        });
        return Edition {
            index: self.index,
            name,
            edition_id: self.edition_id,
            display_name,
            description: self.description,
            build,
            language: self.language,
        };
    }
}

pub fn parse_wim_xml(xml: &str) -> Result<Vec<Edition>, String> {
    let mut editions: Vec<Edition> = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut current: Option<EditionBuilder> = None;
    let mut cursor = 0usize;
    while let Some(relative) = xml[cursor..].find('<') {
        let open = cursor + relative;
        if open > cursor
            && let Some(builder) = current.as_mut()
        {
            let text = decode_entities(&xml[cursor..open]);
            capture_text(builder, &stack, text.trim());
        }
        if xml[open..].starts_with("<!--") {
            let Some(end) = xml[open + 4..].find("-->") else {
                break;
            };
            cursor = open + 4 + end + 3;
            continue;
        }
        if xml[open..].starts_with("<![CDATA[") {
            let Some(end) = xml[open + 9..].find("]]>") else {
                break;
            };
            if let Some(builder) = current.as_mut() {
                capture_text(builder, &stack, xml[open + 9..open + 9 + end].trim());
            }
            cursor = open + 9 + end + 3;
            continue;
        }
        if xml[open..].starts_with("<?") {
            let Some(end) = xml[open + 2..].find("?>") else {
                break;
            };
            cursor = open + 2 + end + 2;
            continue;
        }
        if xml[open..].starts_with("<!") {
            let Some(end) = xml[open + 1..].find('>') else {
                break;
            };
            cursor = open + 1 + end + 1;
            continue;
        }
        let Some(close) = xml[open + 1..].find('>') else {
            return Err(String::from(
                "The WIM XML is incomplete: a tag isn't closed.",
            ));
        };
        let end = open + 1 + close;
        let mut inside = xml[open + 1..end].trim();
        let mut self_closing = false;
        if let Some(stripped) = inside.strip_suffix('/') {
            self_closing = true;
            inside = stripped.trim_end();
        }
        if let Some(closing) = inside.strip_prefix('/') {
            let tag = closing.trim().to_ascii_uppercase();
            if let Some(position) = stack.iter().rposition(|entry| *entry == tag) {
                let was_image = tag == "IMAGE";
                stack.truncate(position);
                if was_image && let Some(builder) = current.take() {
                    editions.push(builder.finish());
                }
            }
        } else if !inside.is_empty() {
            let name_end = inside
                .find(|ch: char| ch.is_whitespace())
                .unwrap_or(inside.len());
            let tag = inside[..name_end].to_ascii_uppercase();
            if tag == "IMAGE" {
                let attributes = &inside[name_end..];
                let index = attr_value(attributes, "INDEX")
                    .and_then(|value| value.parse::<u32>().ok())
                    .unwrap_or((editions.len() + 1) as u32);
                current = Some(EditionBuilder::new(index));
            }
            if !self_closing {
                stack.push(tag);
            }
        }
        cursor = end + 1;
    }
    if editions.is_empty() {
        return Err(String::from("The WIM XML has no image entries."));
    }
    return Ok(editions);
}

fn capture_text(builder: &mut EditionBuilder, stack: &[String], text: &str) {
    if text.is_empty() {
        return;
    }
    let Some(tag) = stack.last() else {
        return;
    };
    match tag.as_str() {
        "NAME" => builder.name = text.to_string(),
        "DISPLAYNAME" => builder.display_name = text.to_string(),
        "DESCRIPTION" => builder.description = text.to_string(),
        "DEFAULT"
            if stack
                .iter()
                .rev()
                .nth(1)
                .is_some_and(|tag| tag == "LANGUAGES") =>
        {
            builder.language = Some(text.to_string());
        }
        "EDITIONID" => {
            let in_windows = stack
                .iter()
                .rev()
                .skip(1)
                .take_while(|entry| entry.as_str() != "IMAGE")
                .any(|entry| entry == "WINDOWS");
            if in_windows {
                builder.edition_id = text.to_string();
            }
        }
        "BUILD" | "SPBUILD" => {
            let ancestors = stack
                .iter()
                .rev()
                .skip(1)
                .take_while(|entry| entry.as_str() != "IMAGE");
            let in_windows = ancestors.clone().any(|entry| entry == "WINDOWS");
            let in_version = ancestors.clone().any(|entry| entry == "VERSION");
            if in_windows
                && in_version
                && let Ok(number) = text.parse::<u32>()
            {
                if tag == "BUILD" {
                    builder.build = Some(number);
                } else {
                    builder.spbuild = Some(number);
                }
            }
        }
        _ => {}
    }
}

fn attr_value(attributes: &str, key: &str) -> Option<String> {
    let upper = attributes.to_ascii_uppercase();
    let key_pos = upper.find(key)?;
    let rest = &attributes[key_pos + key.len()..];
    let eq = rest.find('=')?;
    let value = rest[eq + 1..].trim_start();
    let quote = value.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let inner = &value[1..];
    let end = inner.find(quote)?;
    return Some(decode_entities(&inner[..end]));
}

fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(position) = rest.find('&') {
        out.push_str(&rest[..position]);
        let after = &rest[position..];
        let Some(semicolon) = after.find(';') else {
            out.push_str(after);
            return out;
        };
        let entity = &after[1..semicolon];
        let replacement = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            other if other.starts_with("#x") || other.starts_with("#X") => {
                u32::from_str_radix(&other[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            other if other.starts_with('#') => {
                other[1..].parse::<u32>().ok().and_then(char::from_u32)
            }
            _ => None,
        };
        match replacement {
            Some(ch) => out.push(ch),
            None => out.push_str(&after[..=semicolon]),
        }
        rest = &after[semicolon + 1..];
    }
    out.push_str(rest);
    return out;
}

pub fn default_edition_index(editions: &[Edition]) -> usize {
    if editions.len() <= 1 {
        return 0;
    }
    if let Some(position) = editions
        .iter()
        .position(|edition| edition.edition_id.eq_ignore_ascii_case("Professional"))
    {
        return position;
    }
    if let Some(position) = editions
        .iter()
        .position(|edition| is_pro_name(&edition.name) || is_pro_name(&edition.display_name))
    {
        return position;
    }
    return 0;
}

fn is_pro_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.contains("pro n")
        || lower.contains("pro education")
        || lower.contains("pro workstation")
    {
        return false;
    }
    return lower.ends_with(" pro") || lower.contains(" pro ") || lower.contains("professional");
}

pub fn picker_needed(editions: &[Edition]) -> bool {
    return editions.len() > 1;
}

pub fn parse_xml_bounds(header: &[u8]) -> Result<(u64, u64), String> {
    if header.len() < 208 {
        return Err(String::from("The WIM header is incomplete."));
    }
    if &header[..8] != b"MSWIM\0\0\0" {
        return Err(String::from(
            "This isn't a WIM or ESD file: the MSWIM signature is missing.",
        ));
    }
    let mut offset_bytes = [0u8; 8];
    offset_bytes.copy_from_slice(&header[80..88]);
    let mut size_bytes = [0u8; 8];
    size_bytes.copy_from_slice(&header[88..96]);
    let offset = u64::from_le_bytes(offset_bytes);
    let size = u64::from_le_bytes(size_bytes);
    if offset == 0 || size == 0 {
        return Err(String::from("The WIM header has no XML metadata."));
    }
    if size > 64 * 1024 * 1024 {
        return Err(String::from("The WIM XML metadata is too large."));
    }
    return Ok((offset, size));
}

pub fn decode_xml_bytes(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xff, 0xfe]) {
        return decode_utf16le(&bytes[2..]);
    }
    if bytes.starts_with(&[0xfe, 0xff]) {
        return decode_utf16be(&bytes[2..]);
    }
    if bytes.starts_with(&[0xef, 0xbb, 0xbf]) {
        return String::from_utf8_lossy(&bytes[3..]).to_string();
    }
    let looks_utf16 = bytes
        .iter()
        .take(64)
        .skip(1)
        .step_by(2)
        .any(|byte| *byte == 0);
    if looks_utf16 {
        return decode_utf16le(bytes);
    }
    return String::from_utf8_lossy(bytes).to_string();
}

fn decode_utf16le(bytes: &[u8]) -> String {
    let chunks = bytes.as_chunks::<2>().0;
    let units: Vec<u16> = chunks
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    return clean_text(String::from_utf16_lossy(&units));
}

fn decode_utf16be(bytes: &[u8]) -> String {
    let chunks = bytes.as_chunks::<2>().0;
    let units: Vec<u16> = chunks
        .iter()
        .map(|pair| u16::from_be_bytes(*pair))
        .collect();
    return clean_text(String::from_utf16_lossy(&units));
}

fn clean_text(text: String) -> String {
    let mut cleaned = text;
    if cleaned.starts_with('\u{feff}') {
        cleaned.remove(0);
    }
    return cleaned
        .trim_end_matches(|ch: char| ch == '\0' || ch.is_whitespace())
        .to_string();
}

pub fn read_wim_xml(path: &Path) -> Result<String, String> {
    let mut file =
        File::open(path).map_err(|err| format!("Can't open {}: {err}.", path.display()))?;
    let mut header = [0u8; 208];
    file.read_exact(&mut header)
        .map_err(|err| format!("Can't read the WIM header from {}: {err}.", path.display()))?;
    let (offset, size) = parse_xml_bounds(&header)?;
    file.seek(SeekFrom::Start(offset))
        .map_err(|err| format!("Can't seek to the WIM XML in {}: {err}.", path.display()))?;
    let mut bytes = vec![0u8; size as usize];
    file.read_exact(&mut bytes)
        .map_err(|err| format!("Can't read the WIM XML from {}: {err}.", path.display()))?;
    return Ok(decode_xml_bytes(&bytes));
}

pub fn read_editions(path: &Path) -> Result<Vec<Edition>, String> {
    let xml = read_wim_xml(path)?;
    return parse_wim_xml(&xml);
}

pub fn locate_image(roots: &[PathBuf]) -> Option<PathBuf> {
    for relative in [
        r"sources\install.wim",
        r"sources\install.esd",
        r"install.wim",
        r"install.esd",
    ] {
        for root in roots {
            let candidate = root.join(relative);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    return None;
}

pub fn find_install_image() -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for letter in b'C'..=b'Z' {
        let letter = letter as char;
        let root = PathBuf::from(format!("{letter}:\\"));
        if root.is_dir() {
            roots.push(root);
        }
    }
    return locate_image(&roots);
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<WIM>
  <TOTALBYTES>6000000000</TOTALBYTES>
  <IMAGE INDEX="1">
    <WINDOWS>
      <ARCH>9</ARCH>
      <EDITIONID>Core</EDITIONID>
      <INSTALLATIONTYPE>Client</INSTALLATIONTYPE>
    </WINDOWS>
    <NAME>Windows 11 Home</NAME>
    <DESCRIPTION>Windows 11 Home</DESCRIPTION>
    <DISPLAYNAME>Windows 11 Home</DISPLAYNAME>
  </IMAGE>
  <IMAGE INDEX="2">
    <WINDOWS>
      <ARCH>9</ARCH>
      <EDITIONID>CoreN</EDITIONID>
      <INSTALLATIONTYPE>Client</INSTALLATIONTYPE>
    </WINDOWS>
    <NAME>Windows 11 Home N</NAME>
    <DISPLAYNAME>Windows 11 Home N</DISPLAYNAME>
  </IMAGE>
  <IMAGE INDEX="3">
    <WINDOWS>
      <ARCH>9</ARCH>
      <EDITIONID>Professional</EDITIONID>
      <INSTALLATIONTYPE>Client</INSTALLATIONTYPE>
    </WINDOWS>
    <NAME>Windows 11 Pro</NAME>
    <DESCRIPTION>Windows 11 Pro</DESCRIPTION>
    <DISPLAYNAME>Windows 11 Pro</DISPLAYNAME>
  </IMAGE>
  <IMAGE INDEX="4">
    <WINDOWS>
      <ARCH>9</ARCH>
      <EDITIONID>ProfessionalN</EDITIONID>
      <INSTALLATIONTYPE>Client</INSTALLATIONTYPE>
    </WINDOWS>
    <NAME>Windows 11 Pro N</NAME>
    <DISPLAYNAME>Windows 11 Pro N</DISPLAYNAME>
  </IMAGE>
  <IMAGE INDEX="5">
    <WINDOWS>
      <ARCH>9</ARCH>
      <EDITIONID>Enterprise</EDITIONID>
      <INSTALLATIONTYPE>Client</INSTALLATIONTYPE>
    </WINDOWS>
    <NAME>Windows 11 Enterprise</NAME>
    <DISPLAYNAME>Windows 11 Enterprise</DISPLAYNAME>
  </IMAGE>
</WIM>"#;

    #[test]
    fn parses_editions_from_wim_xml() {
        let editions = parse_wim_xml(SAMPLE_XML).expect("xml parses");
        assert_eq!(editions.len(), 5);
        assert_eq!(editions[0].index, 1);
        assert_eq!(editions[0].name, "Windows 11 Home");
        assert_eq!(editions[0].edition_id, "Core");
        assert_eq!(editions[2].index, 3);
        assert_eq!(editions[2].edition_id, "Professional");
        assert_eq!(editions[2].display_name, "Windows 11 Pro");
        assert_eq!(default_edition_index(&editions), 2);
        assert!(picker_needed(&editions));
    }

    #[test]
    fn parses_target_build_from_version_block() {
        let editions = parse_wim_xml(
            r#"<WIM>
            <IMAGE INDEX="1">
              <WINDOWS>
                <EDITIONID>Professional</EDITIONID>
                <LANGUAGES><LANGUAGE>de-DE</LANGUAGE><DEFAULT>de-DE</DEFAULT></LANGUAGES>
                <VERSION>
                  <MAJOR>10</MAJOR>
                  <MINOR>0</MINOR>
                  <BUILD>26300</BUILD>
                  <SPBUILD>9457</SPBUILD>
                  <SPLEVEL>0</SPLEVEL>
                </VERSION>
              </WINDOWS>
              <NAME>Windows 11 Pro</NAME>
            </IMAGE>
            <IMAGE INDEX="2">
              <WINDOWS><EDITIONID>Core</EDITIONID></WINDOWS>
              <NAME>Windows 11 Home</NAME>
            </IMAGE>
            </WIM>"#,
        )
        .unwrap();
        assert_eq!(
            editions[0].build,
            Some(Build {
                number: 26300,
                ubr: 9457
            })
        );
        assert_eq!(editions[1].build, None);
        assert_eq!(editions[0].language.as_deref(), Some("de-DE"));
        assert_eq!(editions[1].language, None);
    }

    #[test]
    fn pro_name_fallback_skips_pro_n_and_education() {
        let editions = parse_wim_xml(
            r#"<WIM>
            <IMAGE INDEX="1"><NAME>Windows 11 Pro N</NAME></IMAGE>
            <IMAGE INDEX="2"><NAME>Windows 11 Pro Education</NAME></IMAGE>
            <IMAGE INDEX="3"><NAME>Windows 11 Pro</NAME></IMAGE>
            </WIM>"#,
        )
        .unwrap();
        assert_eq!(default_edition_index(&editions), 2);
        assert!(!is_pro_name("Windows 11 Pro N"));
        assert!(!is_pro_name("Windows 11 Pro Education"));
        assert!(is_pro_name("Windows 11 Pro"));
    }

    #[test]
    fn single_edition_skips_picker_and_defaults_to_first() {
        let editions = parse_wim_xml(
            r#"<WIM><IMAGE INDEX="7"><WINDOWS><EDITIONID>Enterprise</EDITIONID></WINDOWS><NAME>Windows 11 Enterprise</NAME></IMAGE></WIM>"#,
        )
        .unwrap();
        assert_eq!(editions.len(), 1);
        assert_eq!(editions[0].index, 7);
        assert_eq!(default_edition_index(&editions), 0);
        assert!(!picker_needed(&editions));
        assert!(editions[0].label().contains("index 7"));
    }

    #[test]
    fn entities_and_cdata_decode() {
        let editions = parse_wim_xml(
            r#"<WIM><IMAGE INDEX="1"><NAME>Windows &amp; Pro</NAME><DESCRIPTION><![CDATA[ useful ]]></DESCRIPTION></IMAGE></WIM>"#,
        )
        .unwrap();
        assert_eq!(editions[0].name, "Windows & Pro");
        assert_eq!(editions[0].description, "useful");
        assert_eq!(decode_entities("a&#65;&#x42;&lt;"), "aAB<");
    }

    #[test]
    fn empty_or_invalid_xml_is_rejected() {
        assert!(parse_wim_xml("<WIM></WIM>").is_err());
        assert!(parse_wim_xml("<WIM><IMAGE INDEX=\"1\">").is_err());
    }

    #[test]
    fn xml_bounds_follow_wim_header_layout() {
        let mut header = [0u8; 208];
        header[..5].copy_from_slice(b"MSWIM");
        header[80..88].copy_from_slice(&1024u64.to_le_bytes());
        header[88..96].copy_from_slice(&256u64.to_le_bytes());
        assert_eq!(parse_xml_bounds(&header), Ok((1024, 256)));
        header[0] = b'X';
        assert!(parse_xml_bounds(&header).is_err());
        header[0] = b'M';
        header[5] = b'X';
        assert!(parse_xml_bounds(&header).is_err());
        assert!(parse_xml_bounds(&header[..100]).is_err());
    }

    #[test]
    fn header_and_utf16_xml_round_trip_from_file() {
        let xml = r#"<WIM><IMAGE INDEX="3"><WINDOWS><EDITIONID>Professional</EDITIONID></WINDOWS><NAME>Windows 11 Pro</NAME></IMAGE></WIM>"#;
        let mut encoded: Vec<u8> = vec![0xff, 0xfe];
        for unit in xml.encode_utf16() {
            encoded.extend_from_slice(&unit.to_le_bytes());
        }
        let offset = 208u64;
        let mut header = [0u8; 208];
        header[..5].copy_from_slice(b"MSWIM");
        header[80..88].copy_from_slice(&offset.to_le_bytes());
        header[88..96].copy_from_slice(&(encoded.len() as u64).to_le_bytes());
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |diff| diff.as_nanos());
        let path =
            std::env::temp_dir().join(format!("winforge-wim-{}-{nanos}.wim", std::process::id()));
        let mut data = header.to_vec();
        data.extend_from_slice(&encoded);
        std::fs::write(&path, data).unwrap();
        let editions = read_editions(&path).expect("editions load");
        let _ = std::fs::remove_file(&path);
        assert_eq!(editions.len(), 1);
        assert_eq!(editions[0].index, 3);
        assert_eq!(editions[0].edition_id, "Professional");
    }

    #[test]
    fn locate_image_prefers_sources_install_wim() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |diff| diff.as_nanos());
        let root =
            std::env::temp_dir().join(format!("winforge-iso-{}-{nanos}", std::process::id()));
        let sources = root.join("sources");
        std::fs::create_dir_all(&sources).unwrap();
        std::fs::write(sources.join("install.esd"), b"x").unwrap();
        assert_eq!(
            locate_image(std::slice::from_ref(&root)),
            Some(sources.join("install.esd"))
        );
        std::fs::write(sources.join("install.wim"), b"x").unwrap();
        assert_eq!(
            locate_image(std::slice::from_ref(&root)),
            Some(sources.join("install.wim"))
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
