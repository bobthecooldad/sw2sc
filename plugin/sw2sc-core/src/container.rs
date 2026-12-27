//! SolidCraft's saved designs: a zip with the design's JSON in `document.json` (older ones, and
//! the ones this converter writes, are that JSON alone). Only what editing a saved design takes:
//! reading its entries and writing them back.

use miniz_oxide::{deflate::compress_to_vec, inflate::decompress_to_vec_with_limit};
use serde_json::Value;

const DOCUMENT: &str = "document.json";
/// The largest entry read.
const MAX_ENTRY: usize = 2 << 30;

/// A design file's entries, in order; `None` in place of a list for one that is bare JSON.
pub struct Container {
    entries: Option<Vec<(String, Vec<u8>)>>,
    pub design: Value,
}

fn u16_le(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize)
}

fn u32_le(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
}

fn crc32(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        std::array::from_fn(|i| (0..8).fold(i as u32, |c, _| if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 }))
    });
    !data.iter().fold(!0u32, |c, b| table[((c ^ *b as u32) & 0xff) as usize] ^ (c >> 8))
}

/// The entries of a zip (stored or deflated ones, as SolidCraft writes).
fn unzip(b: &[u8]) -> Option<Vec<(String, Vec<u8>)>> {
    let end = (0..=b.len().checked_sub(22)?).rev().take(66_000).find(|&i| b[i..].starts_with(b"PK\x05\x06"))?;
    let (count, mut at) = (u16_le(b, end + 10)?, u32_le(b, end + 16)?);
    let mut out = Vec::new();
    for _ in 0..count {
        if !b.get(at..)?.starts_with(b"PK\x01\x02") {
            return None;
        }
        let (method, packed, size) = (u16_le(b, at + 10)?, u32_le(b, at + 20)?, u32_le(b, at + 24)?);
        let (name, extra, comment, local) = (u16_le(b, at + 28)?, u16_le(b, at + 30)?, u16_le(b, at + 32)?, u32_le(b, at + 42)?);
        let start = local + 30 + u16_le(b, local + 26)? + u16_le(b, local + 28)?;
        let data = b.get(start..start.checked_add(packed)?)?;
        let data = match method {
            0 => data.to_vec(),
            8 => decompress_to_vec_with_limit(data, size.min(MAX_ENTRY)).ok()?,
            _ => return None,
        };
        (data.len() == size).then_some(())?;
        out.push((String::from_utf8(b.get(at + 46..at + 46 + name)?.to_vec()).ok()?, data));
        at += 46 + name + extra + comment;
    }
    Some(out)
}

fn zip(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let (mut out, mut list) = (Vec::new(), Vec::new());
    for (name, data) in entries {
        let packed = compress_to_vec(data, 6);
        let (method, body): (u16, &[u8]) = if packed.len() < data.len() { (8, &packed) } else { (0, data) };
        let mut head = Vec::new();
        head.extend(20u16.to_le_bytes()); // the version that reads it
        head.extend(0x0800u16.to_le_bytes()); // names in UTF-8
        head.extend(method.to_le_bytes());
        head.extend([0, 0, 0x21, 0]); // 1980-01-01: the same design gives the same file
        head.extend(crc32(data).to_le_bytes());
        head.extend((body.len() as u32).to_le_bytes());
        head.extend((data.len() as u32).to_le_bytes());
        head.extend((name.len() as u16).to_le_bytes());
        head.extend(0u16.to_le_bytes());
        let at = out.len() as u32;
        out.extend(b"PK\x03\x04");
        out.extend(&head);
        out.extend(name.as_bytes());
        out.extend(body);
        list.extend(b"PK\x01\x02");
        list.extend(20u16.to_le_bytes());
        list.extend(&head);
        list.extend([0; 10]); // no comment, disk 0, no attributes
        list.extend(at.to_le_bytes());
        list.extend(name.as_bytes());
    }
    let (at, len, n) = (out.len() as u32, list.len() as u32, (entries.len() as u16).to_le_bytes());
    out.extend(list);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend(n);
    out.extend(n);
    out.extend(len.to_le_bytes());
    out.extend(at.to_le_bytes());
    out.extend([0, 0]);
    out
}

impl Container {
    pub fn read(bytes: &[u8]) -> Option<Self> {
        if bytes.first() == Some(&b'{') {
            return Some(Container { entries: None, design: serde_json::from_slice(bytes).ok()? });
        }
        let entries = unzip(bytes)?;
        let design = serde_json::from_slice(&entries.iter().find(|e| e.0 == DOCUMENT)?.1).ok()?;
        Some(Container { entries: Some(entries), design })
    }

    /// The file with the design as it is now, its other entries as read.
    pub fn write(&self) -> Vec<u8> {
        let doc = serde_json::to_vec(&self.design).unwrap_or_default();
        match &self.entries {
            None => doc,
            Some(entries) => zip(&entries.iter().map(|(n, d)| (n.clone(), if n == DOCUMENT { doc.clone() } else { d.clone() })).collect::<Vec<_>>()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_saved_design_is_read_edited_and_written_back() {
        let file = zip(&[("blobs/a.step".into(), vec![7; 500]), (DOCUMENT.into(), br#"{"name":"A"}"#.to_vec()), ("empty".into(), vec![])]);
        let mut c = Container::read(&file).unwrap();
        c.design["name"] = json!("Größe");
        let entries = unzip(&c.write()).unwrap();
        assert_eq!(entries.iter().map(|e| e.0.as_str()).collect::<Vec<_>>(), ["blobs/a.step", DOCUMENT, "empty"]);
        assert_eq!(entries[0].1, vec![7; 500]);
        assert_eq!(Container::read(&c.write()).unwrap().design, json!({"name": "Größe"}));
        // cut short, or not a design at all
        assert!(Container::read(&file[..file.len() - 30]).is_none());
        assert!(Container::read(b"").is_none());
        assert_eq!(Container::read(br#"{"name":"B"}"#).unwrap().write(), br#"{"name":"B"}"#);
    }

    #[test]
    fn checksums_are_zips() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }
}
