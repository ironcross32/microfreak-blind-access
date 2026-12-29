//! Applies a patch descriptor written by a release's `build.py` to the
//! official 5.0.0.2084 update, producing the same `.mff` bytes as
//! `build.py`. The app ships only the descriptor (our own code and the
//! expected stock bytes), never Arturia's firmware.

use serde::Deserialize;
use sha2::{Digest, Sha256};

/// The descriptor of the patch this build of the app includes.
pub const BUNDLED: &str = include_str!("../patches/current.json");

#[derive(Debug, Clone, Deserialize)]
pub struct Descriptor {
    pub format: String,
    pub patch_version: String,
    pub stock_sha256: String,
    pub member_contains: String,
    pub header_len: usize,
    pub body_len: usize,
    pub edits: Vec<Edit>,
    pub append_offset: usize,
    pub append_separator: String,
    pub append_code: String,
    pub pad_byte: u8,
    /// Pad until (pad_base + body length) is a multiple of pad_multiple.
    pub pad_base: usize,
    pub pad_multiple: usize,
    pub flash_limit: usize,
    pub result_sha256: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Edit {
    pub offset: usize,
    pub before: String,
    pub after: String,
}

#[derive(Debug)]
pub enum PatchError {
    Descriptor(String),
    WrongStock,
    Zip(String),
    Layout(String),
    Result(String),
}

impl std::fmt::Display for PatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PatchError::Descriptor(m) => write!(f, "The built-in patch description is invalid: {m}"),
            PatchError::WrongStock => {
                write!(f, "This is not the official MicroFreak 5.0.0.2084 update. Download that exact file from Arturia.")
            }
            PatchError::Zip(m) => write!(f, "The update file could not be read: {m}"),
            PatchError::Layout(m) => write!(f, "The update does not have the expected contents: {m}"),
            PatchError::Result(m) => write!(f, "The patched file failed its final check: {m}"),
        }
    }
}
impl std::error::Error for PatchError {}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

pub fn bundled() -> Descriptor {
    serde_json::from_str(BUNDLED).expect("bundled patch descriptor parses")
}

// Stored-only zip ------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: Vec<u8>,
    pub create_version: u8,
    pub create_system: u8,
    pub extract_version: u16,
    pub reserved: u16,
    pub dos_time: u16,
    pub dos_date: u16,
    pub internal_attr: u16,
    pub external_attr: u32,
    pub extra: Vec<u8>,
    pub comment: Vec<u8>,
    pub data: Vec<u8>,
}

fn u16_at(b: &[u8], i: usize) -> Result<u16, PatchError> {
    b.get(i..i + 2).map(|s| u16::from_le_bytes([s[0], s[1]])).ok_or_else(|| PatchError::Zip("truncated".into()))
}
fn u32_at(b: &[u8], i: usize) -> Result<u32, PatchError> {
    b.get(i..i + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| PatchError::Zip("truncated".into()))
}

pub fn read_zip(b: &[u8]) -> Result<Vec<Entry>, PatchError> {
    let eocd = (0..b.len().saturating_sub(21))
        .rev()
        .find(|&i| b[i..i + 4] == [0x50, 0x4b, 0x05, 0x06])
        .ok_or_else(|| PatchError::Zip("no end record".into()))?;
    let count = u16_at(b, eocd + 10)? as usize;
    let mut at = u32_at(b, eocd + 16)? as usize;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        if u32_at(b, at)? != 0x0201_4b50 {
            return Err(PatchError::Zip("bad central directory".into()));
        }
        let version_made = u16_at(b, at + 4)?;
        let extract_version = u16_at(b, at + 6)?;
        let flags = u16_at(b, at + 8)?;
        let method = u16_at(b, at + 10)?;
        let dos_time = u16_at(b, at + 12)?;
        let dos_date = u16_at(b, at + 14)?;
        let crc = u32_at(b, at + 16)?;
        let csize = u32_at(b, at + 20)? as usize;
        let size = u32_at(b, at + 24)? as usize;
        let nlen = u16_at(b, at + 28)? as usize;
        let xlen = u16_at(b, at + 30)? as usize;
        let clen = u16_at(b, at + 32)? as usize;
        let internal_attr = u16_at(b, at + 36)?;
        let external_attr = u32_at(b, at + 38)?;
        let offset = u32_at(b, at + 42)? as usize;
        if method != 0 || csize != size || flags & 1 != 0 {
            return Err(PatchError::Zip("unexpected compression".into()));
        }
        let name = b.get(at + 46..at + 46 + nlen).ok_or_else(|| PatchError::Zip("truncated".into()))?.to_vec();
        let extra = b[at + 46 + nlen..at + 46 + nlen + xlen].to_vec();
        let comment = b[at + 46 + nlen + xlen..at + 46 + nlen + xlen + clen].to_vec();
        if u32_at(b, offset)? != 0x0403_4b50 {
            return Err(PatchError::Zip("bad local header".into()));
        }
        let start = offset + 30 + u16_at(b, offset + 26)? as usize + u16_at(b, offset + 28)? as usize;
        let data = b.get(start..start + size).ok_or_else(|| PatchError::Zip("truncated".into()))?.to_vec();
        if crc32fast::hash(&data) != crc {
            return Err(PatchError::Zip("checksum mismatch".into()));
        }
        entries.push(Entry {
            name,
            create_version: (version_made & 255) as u8,
            create_system: (version_made >> 8) as u8,
            extract_version,
            reserved: 0,
            dos_time,
            dos_date,
            internal_attr,
            external_attr,
            extra,
            comment,
            data,
        });
        at += 46 + nlen + xlen + clen;
    }
    Ok(entries)
}

/// Writes entries the way CPython's `ZipFile.writestr` does for stored
/// members in a seekable file with no archive comment.
pub fn write_zip(entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut offsets = Vec::new();
    for e in entries {
        offsets.push(out.len() as u32);
        let crc = crc32fast::hash(&e.data);
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&e.extract_version.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // stored
        out.extend_from_slice(&e.dos_time.to_le_bytes());
        out.extend_from_slice(&e.dos_date.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(e.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(e.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
        out.extend_from_slice(&(e.extra.len() as u16).to_le_bytes());
        out.extend_from_slice(&e.name);
        out.extend_from_slice(&e.extra);
        out.extend_from_slice(&e.data);
    }
    let cd_start = out.len() as u32;
    for (e, offset) in entries.iter().zip(&offsets) {
        out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        out.push(e.create_version);
        out.push(e.create_system);
        out.extend_from_slice(&e.extract_version.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&e.dos_time.to_le_bytes());
        out.extend_from_slice(&e.dos_date.to_le_bytes());
        out.extend_from_slice(&crc32fast::hash(&e.data).to_le_bytes());
        out.extend_from_slice(&(e.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(e.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
        out.extend_from_slice(&(e.extra.len() as u16).to_le_bytes());
        out.extend_from_slice(&(e.comment.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // disk
        out.extend_from_slice(&e.internal_attr.to_le_bytes());
        out.extend_from_slice(&e.external_attr.to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&e.name);
        out.extend_from_slice(&e.extra);
        out.extend_from_slice(&e.comment);
    }
    let cd_size = out.len() as u32 - cd_start;
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_start.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

// Patch ----------------------------------------------------------------------

fn unhex(s: &str) -> Result<Vec<u8>, PatchError> {
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    hex::decode(clean).map_err(|e| PatchError::Descriptor(e.to_string()))
}

/// Patches the stock update. Checks the stock hash, every original byte,
/// the layout and, when the descriptor records one, the result hash.
pub fn apply(descriptor: &Descriptor, stock: &[u8]) -> Result<Vec<u8>, PatchError> {
    if descriptor.format != "mfba-patch-1" {
        return Err(PatchError::Descriptor(format!("unknown format {}", descriptor.format)));
    }
    if sha256_hex(stock) != descriptor.stock_sha256 {
        return Err(PatchError::WrongStock);
    }
    let mut entries = read_zip(stock)?;
    let mut matches = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| String::from_utf8_lossy(&e.name).contains(&descriptor.member_contains));
    let (index, _) = matches.next().ok_or_else(|| PatchError::Layout("main processor image missing".into()))?;
    if matches.next().is_some() {
        return Err(PatchError::Layout("more than one main image".into()));
    }
    let member = &entries[index].data;
    let h = descriptor.header_len;
    if member.len() < h + 1 {
        return Err(PatchError::Layout("main image too short".into()));
    }
    let mut header = member[..h].to_vec();
    let mut body = member[h..member.len() - 1].to_vec();
    if body.len() != descriptor.body_len || descriptor.append_offset != body.len() + 1 {
        return Err(PatchError::Layout("unexpected main image size".into()));
    }
    for edit in &descriptor.edits {
        let before = unhex(&edit.before)?;
        let after = unhex(&edit.after)?;
        if before.len() != after.len() {
            return Err(PatchError::Descriptor("edit lengths differ".into()));
        }
        let site = body
            .get_mut(edit.offset..edit.offset + before.len())
            .ok_or_else(|| PatchError::Layout(format!("site {:#x} out of range", edit.offset)))?;
        if *site != before[..] {
            return Err(PatchError::Layout(format!("unexpected bytes at {:#x}", edit.offset)));
        }
        site.copy_from_slice(&after);
    }
    let code = unhex(&descriptor.append_code)?;
    if code.is_empty() {
        return Err(PatchError::Descriptor("no patch code".into()));
    }
    body.extend(unhex(&descriptor.append_separator)?);
    if body.len() != descriptor.append_offset {
        return Err(PatchError::Descriptor("append offset mismatch".into()));
    }
    body.extend(&code);
    while !(descriptor.pad_base + body.len()).is_multiple_of(descriptor.pad_multiple) {
        body.push(descriptor.pad_byte);
    }
    if body.len() > descriptor.flash_limit {
        return Err(PatchError::Layout("patched application exceeds flash".into()));
    }
    let checksum = body.iter().fold(0u8, |a, b| a ^ b);
    header[1] = checksum;
    let mut patched = header;
    patched.extend(&body);
    patched.push(checksum);
    entries[index].data = patched;
    let result = write_zip(&entries);
    // Read our own output back the way MCC will.
    let reread = read_zip(&result).map_err(|e| PatchError::Result(e.to_string()))?;
    if reread.len() != entries.len() {
        return Err(PatchError::Result("entry count".into()));
    }
    if let Some(expected) = &descriptor.result_sha256
        && sha256_hex(&result) != *expected
    {
        return Err(PatchError::Result("the output differs from the released build".into()));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_descriptor_parses() {
        let d = bundled();
        assert_eq!(d.format, "mfba-patch-1");
        assert!(d.result_sha256.is_some());
    }

    #[test]
    fn zip_round_trip() {
        let e = Entry {
            name: b"a.bin".to_vec(),
            create_version: 20,
            create_system: 0,
            extract_version: 20,
            reserved: 0,
            dos_time: 0x4b5c,
            dos_date: 0x56be,
            internal_attr: 0,
            external_attr: 0x81b6_0000,
            extra: vec![],
            comment: vec![],
            data: vec![1, 2, 3],
        };
        let z = write_zip(std::slice::from_ref(&e));
        let back = read_zip(&z).unwrap();
        assert_eq!(back[0].data, e.data);
        assert_eq!(write_zip(&back), z);
    }

    /// Byte-for-byte equality with build.py, when the stock update is present.
    #[test]
    fn matches_build_py_when_stock_available() {
        let Ok(path) = std::env::var("MFBA_STOCK_MFF") else {
            eprintln!("MFBA_STOCK_MFF not set; skipping");
            return;
        };
        let stock = std::fs::read(path).unwrap();
        let d = bundled();
        let out = apply(&d, &stock).unwrap();
        assert_eq!(Some(sha256_hex(&out)), d.result_sha256);
    }
}
