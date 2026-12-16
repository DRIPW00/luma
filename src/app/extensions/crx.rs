//! Unpacks CRX2 / CRX3 / plain ZIP archives into an unpacked extension folder.

use std::io::Read;
use std::path::Path;

pub(super) fn unpack_crx_zip_to_dir(crx: &[u8], dest_dir: &Path) -> Result<(), String> {
    let zip_start = if crx.starts_with(b"Cr24") && crx.len() >= 12 {
        let ver = u32::from_le_bytes([crx[4], crx[5], crx[6], crx[7]]);
        if ver == 3 {
            let hdr_len = u32::from_le_bytes([crx[8], crx[9], crx[10], crx[11]]) as usize;
            12usize.saturating_add(hdr_len)
        } else {
            crx.windows(4)
                .position(|w| w == b"PK\x03\x04")
                .ok_or_else(|| "Invalid CRX archive".to_string())?
        }
    } else {
        crx.windows(4)
            .position(|w| w == b"PK\x03\x04")
            .ok_or_else(|| "Invalid CRX/ZIP archive".to_string())?
    };

    let zip = crx.get(zip_start..).ok_or_else(|| "Truncated CRX archive".to_string())?;
    let eocd_min = zip.len().saturating_sub(65_557);
    let eocd_pos = zip[eocd_min..]
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .map(|p| eocd_min + p)
        .ok_or_else(|| "ZIP central directory missing".to_string())?;
    if eocd_pos + 22 > zip.len() {
        return Err("Truncated ZIP EOCD".to_string());
    }
    let cd_size = u32::from_le_bytes([zip[eocd_pos + 12], zip[eocd_pos + 13], zip[eocd_pos + 14], zip[eocd_pos + 15]]) as usize;
    let cd_off = u32::from_le_bytes([zip[eocd_pos + 16], zip[eocd_pos + 17], zip[eocd_pos + 18], zip[eocd_pos + 19]]) as usize;
    let cd_end = cd_off.checked_add(cd_size).filter(|&end| end <= zip.len()).ok_or_else(|| "Invalid ZIP central directory bounds".to_string())?;

    let mut pos = cd_off;
    while pos + 46 <= cd_end {
        if &zip[pos..pos + 4] != b"PK\x01\x02" {
            break;
        }
        let method = u16::from_le_bytes([zip[pos + 10], zip[pos + 11]]);
        let comp_size = u32::from_le_bytes([zip[pos + 20], zip[pos + 21], zip[pos + 22], zip[pos + 23]]) as usize;
        let name_len = u16::from_le_bytes([zip[pos + 28], zip[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([zip[pos + 30], zip[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([zip[pos + 32], zip[pos + 33]]) as usize;
        let local_off = u32::from_le_bytes([zip[pos + 42], zip[pos + 43], zip[pos + 44], zip[pos + 45]]) as usize;
        let name_start = pos + 46;
        let next_pos = name_start + name_len + extra_len + comment_len;
        if next_pos > cd_end {
            return Err("Truncated ZIP entry".to_string());
        }
        let raw_name = std::str::from_utf8(&zip[name_start..name_start + name_len]).unwrap_or("");
        pos = next_pos;

        if raw_name.is_empty() || raw_name.ends_with('/') {
            continue;
        }
        let rel = Path::new(raw_name);
        if rel.is_absolute() || rel.components().any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::RootDir | std::path::Component::Prefix(_))) {
            continue;
        }
        if local_off + 30 > zip.len() || &zip[local_off..local_off + 4] != b"PK\x03\x04" {
            return Err("Invalid local ZIP header".to_string());
        }
        let l_name_len = u16::from_le_bytes([zip[local_off + 26], zip[local_off + 27]]) as usize;
        let l_extra_len = u16::from_le_bytes([zip[local_off + 28], zip[local_off + 29]]) as usize;
        let data_start = local_off + 30 + l_name_len + l_extra_len;
        let data_end = data_start.checked_add(comp_size).filter(|&e| e <= zip.len()).ok_or_else(|| "Invalid ZIP payload bounds".to_string())?;
        let payload = &zip[data_start..data_end];

        let out_bytes = match method {
            0 => payload.to_vec(),
            8 => {
                let dec = flate2::read::DeflateDecoder::new(payload);
                let mut buf = Vec::new();
                dec.take(32 * 1024 * 1024)
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("Deflate unpack error: {e}"))?;
                buf
            }
            _ => return Err(format!("Unsupported ZIP compression method: {method}")),
        };
        let out_path = dest_dir.join(rel);
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Unpack mkdir error: {e}"))?;
        }
        std::fs::write(&out_path, &out_bytes).map_err(|e| format!("Unpack write error: {e}"))?;
    }
    Ok(())
}
