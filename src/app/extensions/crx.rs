//! Unpacks CRX2 / CRX3 / plain ZIP archives into an unpacked extension folder.
//!
//! Unpacking is strict: anything that would leave a partial or altered extension
//! on disk is an error.

use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::Read;
use std::path::Path;

const MAX_ENTRY_BYTES: u64 = 64 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 200 * 1024 * 1024;

const LOCAL_SIG: &[u8] = b"PK\x03\x04";
const CENTRAL_SIG: &[u8] = b"PK\x01\x02";
const END_SIG: &[u8] = b"PK\x05\x06";
const END_LEN: usize = 22;
const FLAG_ENCRYPTED: u16 = 1;
const FLAG_UTF8: u16 = 1 << 11;

/// CP437 code points 0x80..=0xFF, the ZIP default when the UTF-8 flag is not set.
const CP437_HIGH: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

struct Entry<'a> {
    name: String,
    flags: u16,
    method: u16,
    crc: u32,
    compressed: &'a [u8],
    size: u64,
}

fn u16_at(data: &[u8], at: usize) -> Result<u16, String> {
    data.get(at..at + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or_else(|| "Truncated archive".to_string())
}

fn u32_at(data: &[u8], at: usize) -> Result<u32, String> {
    data.get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| "Truncated archive".to_string())
}

/// Returns the ZIP part of a CRX2 / CRX3 package, or the input if it is a plain ZIP.
fn zip_payload(data: &[u8]) -> Result<&[u8], String> {
    if !data.starts_with(b"Cr24") {
        return if data.starts_with(LOCAL_SIG) {
            Ok(data)
        } else {
            Err("Not a CRX or ZIP archive".to_string())
        };
    }
    let start = match u32_at(data, 4)? {
        3 => 12usize.saturating_add(u32_at(data, 8)? as usize),
        2 => 16usize
            .saturating_add(u32_at(data, 8)? as usize)
            .saturating_add(u32_at(data, 12)? as usize),
        other => return Err(format!("Unsupported CRX version: {other}")),
    };
    data.get(start..)
        .ok_or_else(|| "Truncated CRX archive".to_string())
}

fn read_varint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *data.get(*pos)?;
        *pos += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

/// The length-delimited fields of a protobuf message as `(field number, bytes)`.
/// Stops at the first field of any other wire type except varint.
fn proto_fields(data: &[u8]) -> impl Iterator<Item = (u64, &[u8])> {
    let mut pos = 0;
    std::iter::from_fn(move || {
        loop {
            let tag = read_varint(data, &mut pos)?;
            match tag & 7 {
                0 => {
                    read_varint(data, &mut pos)?;
                }
                2 => {
                    let len = usize::try_from(read_varint(data, &mut pos)?).ok()?;
                    let value = data.get(pos..pos.checked_add(len)?)?;
                    pos += len;
                    return Some((tag >> 3, value));
                }
                _ => return None,
            }
        }
    })
}

/// The extension ID Chromium derives from a public key.
fn id_from_key(public_key: &[u8]) -> String {
    Sha256::digest(public_key)[..16]
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0x0f])
        .map(|nibble| char::from(b'a' + nibble))
        .collect()
}

/// Returns the public key in a CRX3 header that belongs to `extension_id`.
pub(super) fn crx3_public_key<'a>(data: &'a [u8], extension_id: &str) -> Option<&'a [u8]> {
    if !data.starts_with(b"Cr24") || u32_at(data, 4) != Ok(3) {
        return None;
    }
    let header_len = u32_at(data, 8).ok()? as usize;
    let header = data.get(12..12usize.checked_add(header_len)?)?;
    proto_fields(header)
        // Fields 2 and 3 are the RSA and ECDSA key proofs.
        .filter(|(field, _)| matches!(field, 2 | 3))
        .filter_map(|(_, proof)| proto_fields(proof).find(|(field, _)| *field == 1))
        .map(|(_, key)| key)
        .find(|key| id_from_key(key) == extension_id)
}

fn decode_name(raw: &[u8], flags: u16) -> Result<String, String> {
    if flags & FLAG_UTF8 != 0 {
        return String::from_utf8(raw.to_vec())
            .map_err(|_| "Archive entry name is not valid UTF-8".to_string());
    }
    // Many tools write UTF-8 without setting the flag, so try that before CP437.
    if let Ok(name) = std::str::from_utf8(raw) {
        return Ok(name.to_string());
    }
    let high: Vec<char> = CP437_HIGH.chars().collect();
    Ok(raw
        .iter()
        .map(|&b| {
            if b < 0x80 {
                char::from(b)
            } else {
                high[usize::from(b - 0x80)]
            }
        })
        .collect())
}

/// Reads the central directory, failing unless every declared entry is intact.
fn read_entries(zip: &[u8]) -> Result<Vec<Entry<'_>>, String> {
    let search_from = zip.len().saturating_sub(END_LEN + usize::from(u16::MAX));
    let end = zip[search_from..]
        .windows(4)
        .rposition(|w| w == END_SIG)
        .map(|p| search_from + p)
        .ok_or_else(|| "ZIP central directory missing".to_string())?;
    if end + END_LEN > zip.len() {
        return Err("Truncated ZIP end record".to_string());
    }
    let count = u16_at(zip, end + 10)?;
    let cd_size = u32_at(zip, end + 12)?;
    let cd_off = u32_at(zip, end + 16)?;
    if count == u16::MAX || cd_off == u32::MAX {
        return Err("ZIP64 archives are not supported".to_string());
    }
    let cd_end = (cd_off as usize)
        .checked_add(cd_size as usize)
        .filter(|&e| e <= zip.len())
        .ok_or_else(|| "Invalid ZIP central directory bounds".to_string())?;

    let mut entries = Vec::with_capacity(usize::from(count));
    let mut pos = cd_off as usize;
    for _ in 0..count {
        if pos + 46 > cd_end || &zip[pos..pos + 4] != CENTRAL_SIG {
            return Err("Corrupt ZIP central directory".to_string());
        }
        let flags = u16_at(zip, pos + 8)?;
        let name_len = usize::from(u16_at(zip, pos + 28)?);
        let next = pos
            + 46
            + name_len
            + usize::from(u16_at(zip, pos + 30)?)
            + usize::from(u16_at(zip, pos + 32)?);
        if next > cd_end {
            return Err("Truncated ZIP entry".to_string());
        }

        let local = u32_at(zip, pos + 42)? as usize;
        if zip.get(local..local.saturating_add(4)) != Some(LOCAL_SIG) {
            return Err("Invalid local ZIP header".to_string());
        }
        let data_start = local
            + 30
            + usize::from(u16_at(zip, local + 26)?)
            + usize::from(u16_at(zip, local + 28)?);
        let compressed = data_start
            .checked_add(u32_at(zip, pos + 20)? as usize)
            .and_then(|data_end| zip.get(data_start..data_end))
            .ok_or_else(|| "Invalid ZIP payload bounds".to_string())?;

        entries.push(Entry {
            name: decode_name(&zip[pos + 46..pos + 46 + name_len], flags)?,
            flags,
            method: u16_at(zip, pos + 10)?,
            crc: u32_at(zip, pos + 16)?,
            compressed,
            size: u64::from(u32_at(zip, pos + 24)?),
        });
        pos = next;
    }
    if pos != cd_end {
        return Err("ZIP entry count does not match its directory".to_string());
    }
    Ok(entries)
}

/// Converts an entry name into a safe relative path, or `None` for a directory entry.
fn relative_path(name: &str) -> Result<Option<String>, String> {
    let name = name.replace('\\', "/");
    if name.ends_with('/') {
        return Ok(None);
    }
    let unsafe_name = || format!("Unsafe file name in archive: {name}");
    let mut parts = Vec::new();
    for (index, part) in name.split('/').enumerate() {
        match part {
            "." => continue,
            "" if index > 0 => continue,
            "" | ".." => return Err(unsafe_name()),
            _ => {}
        }
        let stem = part.split('.').next().unwrap_or("").to_ascii_lowercase();
        let reserved = matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
            || (stem.len() == 4
                && (stem.starts_with("com") || stem.starts_with("lpt"))
                && stem.ends_with(|c: char| c.is_ascii_digit()));
        if reserved || part.contains(':') || part.ends_with('.') || part.ends_with(' ') {
            return Err(unsafe_name());
        }
        parts.push(part);
    }
    if parts.is_empty() {
        return Err(unsafe_name());
    }
    Ok(Some(parts.join("/")))
}

fn extract(entry: &Entry<'_>) -> Result<Vec<u8>, String> {
    let name = &entry.name;
    if entry.flags & FLAG_ENCRYPTED != 0 {
        return Err(format!("Encrypted files are not supported: {name}"));
    }
    if entry.size > MAX_ENTRY_BYTES {
        return Err(format!("File is too large: {name}"));
    }
    let bytes = match entry.method {
        0 => entry.compressed.to_vec(),
        8 => {
            let mut buf = Vec::new();
            flate2::read::DeflateDecoder::new(entry.compressed)
                .take(entry.size + 1)
                .read_to_end(&mut buf)
                .map_err(|e| format!("Deflate unpack error in {name}: {e}"))?;
            buf
        }
        other => return Err(format!("Unsupported ZIP compression method: {other}")),
    };
    if bytes.len() as u64 != entry.size {
        return Err(format!("Wrong unpacked size for {name}"));
    }
    let mut crc = flate2::Crc::new();
    crc.update(&bytes);
    if crc.sum() != entry.crc {
        return Err(format!("Checksum mismatch for {name}"));
    }
    Ok(bytes)
}

pub(super) fn unpack_crx_zip_to_dir(crx: &[u8], dest_dir: &Path) -> Result<(), String> {
    let entries = read_entries(zip_payload(crx)?)?;
    if entries.iter().map(|e| e.size).sum::<u64>() > MAX_TOTAL_BYTES {
        return Err("Extension is too large when unpacked".to_string());
    }

    // Windows file names are case-insensitive, so compare them that way.
    let mut written = HashSet::new();
    for entry in &entries {
        let Some(rel) = relative_path(&entry.name)? else {
            continue;
        };
        if !written.insert(rel.to_lowercase()) {
            return Err(format!("Duplicate file name in archive: {rel}"));
        }
        let bytes = extract(entry)?;
        let out_path = dest_dir.join(&rel);
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Unpack mkdir error: {e}"))?;
        }
        std::fs::write(&out_path, &bytes).map_err(|e| format!("Unpack write error: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;

    struct Item<'a> {
        name: &'a [u8],
        data: &'a [u8],
        deflate: bool,
    }

    fn stored<'a>(name: &'a [u8], data: &'a [u8]) -> Item<'a> {
        Item {
            name,
            data,
            deflate: false,
        }
    }

    fn build_zip(items: &[Item]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for item in items {
            let body = if item.deflate {
                let mut enc = flate2::write::DeflateEncoder::new(
                    Vec::new(),
                    flate2::Compression::default(),
                );
                enc.write_all(item.data).unwrap();
                enc.finish().unwrap()
            } else {
                item.data.to_vec()
            };
            let mut crc = flate2::Crc::new();
            crc.update(item.data);
            let method: u16 = if item.deflate { 8 } else { 0 };

            // Fields shared by the local and central headers.
            let mut common = Vec::new();
            common.extend_from_slice(&0u16.to_le_bytes()); // flags
            common.extend_from_slice(&method.to_le_bytes());
            common.extend_from_slice(&[0u8; 4]); // time, date
            common.extend_from_slice(&crc.sum().to_le_bytes());
            common.extend_from_slice(&(body.len() as u32).to_le_bytes());
            common.extend_from_slice(&(item.data.len() as u32).to_le_bytes());
            common.extend_from_slice(&(item.name.len() as u16).to_le_bytes());

            let offset = out.len() as u32;
            out.extend_from_slice(LOCAL_SIG);
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&common);
            out.extend_from_slice(&0u16.to_le_bytes()); // extra
            out.extend_from_slice(item.name);
            out.extend_from_slice(&body);

            central.extend_from_slice(CENTRAL_SIG);
            central.extend_from_slice(&[20, 0, 20, 0]);
            central.extend_from_slice(&common);
            central.extend_from_slice(&[0u8; 12]); // extra, comment, disk, attributes
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(item.name);
        }
        let cd_off = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(END_SIG);
        out.extend_from_slice(&[0u8; 4]);
        out.extend_from_slice(&(items.len() as u16).to_le_bytes());
        out.extend_from_slice(&(items.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lumen_crx_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn unpack(tag: &str, data: &[u8]) -> (Result<(), String>, PathBuf) {
        let dir = temp_dir(tag);
        (unpack_crx_zip_to_dir(data, &dir), dir)
    }

    #[test]
    fn unpacks_stored_and_deflated_files_behind_a_crx3_header() {
        let zip = build_zip(&[
            stored(b"manifest.json", b"{}"),
            Item {
                name: b"js/background.js",
                data: b"console.log(1);",
                deflate: true,
            },
        ]);
        let mut crx = b"Cr24".to_vec();
        crx.extend_from_slice(&3u32.to_le_bytes());
        crx.extend_from_slice(&5u32.to_le_bytes());
        crx.extend_from_slice(b"PK\x03\x04x"); // header bytes must not be taken for the ZIP
        crx.extend_from_slice(&zip);

        let (res, dir) = unpack("happy", &crx);
        assert_eq!(res, Ok(()));
        assert_eq!(
            std::fs::read(dir.join("js/background.js")).unwrap(),
            b"console.log(1);"
        );
    }

    #[test]
    fn finds_the_header_key_that_matches_the_extension_id() {
        let proof = |key: &[u8]| {
            let mut p = vec![0x0a, key.len() as u8];
            p.extend_from_slice(key);
            p
        };
        let mut header = Vec::new();
        for key in [&b"other key"[..], &b"publisher key"[..]] {
            let p = proof(key);
            header.extend_from_slice(&[0x12, p.len() as u8]);
            header.extend_from_slice(&p);
        }
        let mut crx = b"Cr24".to_vec();
        crx.extend_from_slice(&3u32.to_le_bytes());
        crx.extend_from_slice(&(header.len() as u32).to_le_bytes());
        crx.extend_from_slice(&header);

        let id = id_from_key(b"publisher key");
        assert_eq!(id.len(), 32);
        assert!(id.bytes().all(|b| (b'a'..=b'p').contains(&b)));
        assert_eq!(crx3_public_key(&crx, &id), Some(&b"publisher key"[..]));
        assert_eq!(crx3_public_key(&crx, &"a".repeat(32)), None);
    }

    #[test]
    fn rejects_a_corrupt_central_directory() {
        let mut zip = build_zip(&[stored(b"manifest.json", b"{}"), stored(b"a.js", b"x")]);
        let second = zip
            .windows(4)
            .enumerate()
            .filter(|(_, w)| *w == CENTRAL_SIG)
            .map(|(i, _)| i)
            .nth(1)
            .unwrap();
        zip[second] = 0;
        assert!(unpack("corrupt", &zip).0.is_err());
    }

    #[test]
    fn rejects_altered_contents() {
        let mut zip = build_zip(&[stored(b"a.js", b"hello")]);
        let at = zip.windows(5).position(|w| w == b"hello").unwrap();
        zip[at] = b'j';
        assert!(unpack("crc", &zip).0.is_err());
    }

    #[test]
    fn rejects_a_file_over_the_size_limit() {
        let big = vec![b'a'; MAX_ENTRY_BYTES as usize + 1];
        let zip = build_zip(&[Item {
            name: b"big.js",
            data: &big,
            deflate: true,
        }]);
        let (res, dir) = unpack("big", &zip);
        assert!(res.is_err());
        assert!(!dir.join("big.js").exists());
    }

    #[test]
    fn keeps_files_with_cp437_names() {
        let zip = build_zip(&[stored(b"caf\x82.js", b"x")]);
        let (res, dir) = unpack("cp437", &zip);
        assert_eq!(res, Ok(()));
        assert!(dir.join("café.js").is_file());
    }

    #[test]
    fn accepts_backslash_directory_entries() {
        let zip = build_zip(&[stored(b"icons\\", b""), stored(b"icons\\a.png", b"x")]);
        let (res, dir) = unpack("backslash", &zip);
        assert_eq!(res, Ok(()));
        assert!(dir.join("icons/a.png").is_file());
    }

    #[test]
    fn rejects_case_colliding_names_and_unsafe_paths() {
        let dup = build_zip(&[
            stored(b"manifest.json", b"{}"),
            stored(b"MANIFEST.JSON", b"{}"),
        ]);
        assert!(unpack("dup", &dup).0.is_err());

        for (i, name) in [&b"../evil"[..], b"/root", b"a:stream", b"con.js", b"x. "]
            .iter()
            .enumerate()
        {
            let zip = build_zip(&[stored(name, b"x")]);
            assert!(unpack(&format!("unsafe{i}"), &zip).0.is_err());
        }
    }
}
