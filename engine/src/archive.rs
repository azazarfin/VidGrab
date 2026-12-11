//! Security-hardened pure-Rust archive extraction (.tar, .tar.gz, .zip) with path-traversal,
//! symlink, and decompression-bomb guards. Zero Python or external archive library dependencies.

use crc32fast::Hasher as Crc32Hasher;
use flate2::read::{DeflateDecoder, GzDecoder};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

pub const MAX_ARCHIVE_FILES: usize = 8_192;
pub const MAX_UNPACKED_BYTES: u64 = 512 * 1024 * 1024;
const TAR_BLOCK: usize = 512;

pub fn sanitize_rel_path(raw: &str) -> Result<PathBuf, String> {
    let cleaned = raw.trim_start_matches("./");
    if cleaned.is_empty() || cleaned.len() > 4096 {
        return Err("Archive contains empty or oversized entry path".to_owned());
    }
    if cleaned.contains('\0') || cleaned.contains('\\') || cleaned.starts_with('/') {
        return Err(format!("Refused unsafe archive path: {raw}"));
    }
    let mut out = PathBuf::new();
    for comp in Path::new(cleaned).components() {
        match comp {
            Component::Normal(part) => {
                let s = part.to_string_lossy();
                if s.is_empty() || s.contains(':') {
                    return Err(format!("Refused invalid path segment in archive: {raw}"));
                }
                out.push(part);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("Refused traversal path in archive: {raw}"));
            }
        }
    }
    if out.as_os_str().is_empty() {
        return Err("Archive entry resolves to empty path".to_owned());
    }
    Ok(out)
}

fn ensure_safe_parent(root: &Path, rel: &Path) -> Result<PathBuf, String> {
    let target = root.join(rel);
    let mut current = root.to_path_buf();
    for comp in rel.parent().into_iter().flat_map(|p| p.components()) {
        current.push(comp);
        if let Ok(meta) = fs::symlink_metadata(&current) {
            if meta.is_symlink() || !meta.is_dir() {
                return Err(format!("Refused non-directory or symlink parent: {}", current.display()));
            }
        } else {
            fs::create_dir(&current).map_err(|e| format!("Failed creating directory: {e}"))?;
        }
    }
    Ok(target)
}

fn parse_octal(field: &[u8]) -> Result<u64, String> {
    let s = std::str::from_utf8(field)
        .map_err(|_| "Invalid non-UTF8 TAR numeric field".to_owned())?
        .trim_matches(|c: char| c == '\0' || c.is_ascii_whitespace());
    if s.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(s, 8).map_err(|_| format!("Invalid octal field in TAR: {s}"))
}

fn parse_tar_str(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

fn parse_pax_path(data: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(data).ok()?;
    for line in text.lines() {
        if let Some((_, kv)) = line.split_once(' ') {
            if let Some(val) = kv.strip_prefix("path=") {
                return Some(val.to_owned());
            }
        }
    }
    None
}

fn verify_tar_checksum(block: &[u8; TAR_BLOCK]) -> bool {
    let Ok(expected) = parse_octal(&block[148..156]) else {
        return false;
    };
    let mut unsigned_sum: u64 = 0;
    let mut signed_sum: i64 = 0;
    for (idx, &b) in block.iter().enumerate() {
        let byte = if (148..156).contains(&idx) { b' ' } else { b };
        unsigned_sum += byte as u64;
        signed_sum += (byte as i8) as i64;
    }
    unsigned_sum == expected || (signed_sum >= 0 && signed_sum as u64 == expected)
}

pub fn extract_tar_reader<R: Read>(mut reader: R, dest: &Path) -> Result<usize, String> {
    fs::create_dir_all(dest).map_err(|e| format!("Failed creating unpack destination: {e}"))?;
    let mut block = [0u8; TAR_BLOCK];
    let mut total_bytes: u64 = 0;
    let mut file_count: usize = 0;
    let mut next_long_name: Option<String> = None;

    loop {
        match reader.read_exact(&mut block) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(err) => return Err(format!("Failed reading TAR header: {err}")),
        }
        if block.iter().all(|&b| b == 0) {
            break;
        }
        if !verify_tar_checksum(&block) {
            return Err("Corrupt TAR header checksum".to_owned());
        }

        let typeflag = block[156];
        let mode = parse_octal(&block[100..108])? as u32;
        let size = parse_octal(&block[124..136])?;
        let padded = ((size + (TAR_BLOCK as u64 - 1)) / TAR_BLOCK as u64) * TAR_BLOCK as u64;

        let raw_name = if let Some(override_name) = next_long_name.take() {
            override_name
        } else {
            let name = parse_tar_str(&block[0..100]);
            let prefix = parse_tar_str(&block[345..500]);
            if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            }
        };

        // PAX extended header ('x') or GNU LongName ('L')
        if typeflag == b'x' || typeflag == b'L' {
            if size > 64 * 1024 {
                return Err("TAR extended header exceeds size limit".to_owned());
            }
            let mut payload = vec![0u8; size as usize];
            reader
                .read_exact(&mut payload)
                .map_err(|e| format!("Truncated TAR metadata block: {e}"))?;
            let rem = padded - size;
            if rem > 0 {
                let mut pad = vec![0u8; rem as usize];
                reader
                    .read_exact(&mut pad)
                    .map_err(|e| format!("Truncated TAR padding: {e}"))?;
            }
            if typeflag == b'x' {
                if let Some(p) = parse_pax_path(&payload) {
                    next_long_name = Some(p);
                }
            } else {
                next_long_name = Some(parse_tar_str(&payload));
            }
            continue;
        }
        // Global PAX header ('g') — skip safely
        if typeflag == b'g' {
            let mut sink = io::sink();
            io::copy(&mut (&mut reader).take(padded), &mut sink)
                .map_err(|e| format!("Failed skipping PAX global header: {e}"))?;
            continue;
        }

        file_count += 1;
        if file_count > MAX_ARCHIVE_FILES {
            return Err("Archive exceeds maximum permitted entry count".to_owned());
        }

        match typeflag {
            b'5' => {
                // Directory
                let trimmed = raw_name.trim_end_matches('/');
                if !trimmed.is_empty() && trimmed != "." {
                    let rel = sanitize_rel_path(trimmed)?;
                    let dir = ensure_safe_parent(dest, &rel)?;
                    fs::create_dir_all(&dir).map_err(|e| format!("Failed creating dir: {e}"))?;
                }
                if padded > 0 {
                    let mut sink = io::sink();
                    io::copy(&mut (&mut reader).take(padded), &mut sink)
                        .map_err(|e| format!("Failed skipping dir payload: {e}"))?;
                }
            }
            b'0' | 0 => {
                // Regular file
                total_bytes = total_bytes.saturating_add(size);
                if total_bytes > MAX_UNPACKED_BYTES {
                    return Err("Unpacked archive exceeds maximum permitted size".to_owned());
                }
                let rel = sanitize_rel_path(&raw_name)?;
                let target = ensure_safe_parent(dest, &rel)?;
                if fs::symlink_metadata(&target).is_ok() {
                    return Err(format!("Duplicate entry in archive: {}", rel.display()));
                }
                let mut out = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&target)
                    .map_err(|e| format!("Failed creating unpacked file: {e}"))?;
                let copied = io::copy(&mut (&mut reader).take(size), &mut out)
                    .map_err(|e| format!("Failed writing unpacked file: {e}"))?;
                if copied != size {
                    return Err("Truncated TAR entry payload".to_owned());
                }
                out.flush().map_err(|e| format!("Flush failed: {e}"))?;
                #[cfg(unix)]
                {
                    let perm = if (mode & 0o111) != 0 { 0o755 } else { 0o644 };
                    fs::set_permissions(&target, fs::Permissions::from_mode(perm))
                        .map_err(|e| format!("Failed setting permissions: {e}"))?;
                }
                #[cfg(not(unix))]
                let _ = mode;

                let rem = padded - size;
                if rem > 0 {
                    let mut pad = vec![0u8; rem as usize];
                    reader
                        .read_exact(&mut pad)
                        .map_err(|e| format!("Truncated TAR padding: {e}"))?;
                }
            }
            b'1' | b'2' => {
                return Err(format!("Refused symlink or hardlink entry in archive: {raw_name}"));
            }
            other => {
                return Err(format!("Refused unsupported TAR entry type '{other}' for {raw_name}"));
            }
        }
    }
    Ok(file_count)
}

pub fn extract_tar_file(archive: &Path, dest: &Path) -> Result<usize, String> {
    let file = File::open(archive).map_err(|e| format!("Failed opening TAR archive: {e}"))?;
    extract_tar_reader(file, dest)
}

pub fn extract_tar_gz_file(archive: &Path, dest: &Path) -> Result<usize, String> {
    let file = File::open(archive).map_err(|e| format!("Failed opening tar.gz archive: {e}"))?;
    let gz = GzDecoder::new(file);
    extract_tar_reader(gz, dest)
}

// ---------------------------------------------------------------------------
// Pure-Rust ZIP reader (Central Directory + Stored/Deflate + CRC-32 verified)
// ---------------------------------------------------------------------------

struct ZipCentralEntry {
    name: String,
    compression: u16,
    crc32: u32,
    compressed_size: u64,
    uncompressed_size: u64,
    local_header_offset: u64,
    external_attr: u32,
}

fn read_u16_le(slice: &[u8]) -> u16 {
    u16::from_le_bytes([slice[0], slice[1]])
}

fn read_u32_le(slice: &[u8]) -> u32 {
    u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]])
}

fn parse_zip_directory(file: &mut File) -> Result<Vec<ZipCentralEntry>, String> {
    let file_len = file
        .metadata()
        .map_err(|e| format!("Cannot stat ZIP archive: {e}"))?
        .len();
    if file_len < 22 {
        return Err("ZIP archive is truncated".to_owned());
    }
    let tail_len = file_len.min(65_557) as usize;
    let tail_start = file_len - tail_len as u64;
    file.seek(SeekFrom::Start(tail_start))
        .map_err(|e| format!("Seek failed: {e}"))?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail)
        .map_err(|e| format!("Read failed: {e}"))?;

    // Locate EOCD signature 0x06054b50 from the end.
    let mut eocd_pos = None;
    for pos in (0..=tail_len.saturating_sub(22)).rev() {
        if &tail[pos..pos + 4] == b"PK\x05\x06" {
            let comment_len = read_u16_le(&tail[pos + 20..pos + 22]) as usize;
            if pos + 22 + comment_len == tail_len {
                eocd_pos = Some(pos);
                break;
            }
        }
    }
    let pos = eocd_pos.ok_or_else(|| "ZIP archive missing End of Central Directory record".to_owned())?;
    let entry_count = read_u16_le(&tail[pos + 10..pos + 12]) as usize;
    let cd_size = read_u32_le(&tail[pos + 12..pos + 16]) as u64;
    let cd_offset = read_u32_le(&tail[pos + 16..pos + 20]) as u64;

    if entry_count > MAX_ARCHIVE_FILES {
        return Err("ZIP archive exceeds maximum entry count".to_owned());
    }
    if cd_size > 32 * 1024 * 1024 || cd_offset.saturating_add(cd_size) > file_len {
        return Err("ZIP central directory bounds are invalid".to_owned());
    }

    file.seek(SeekFrom::Start(cd_offset))
        .map_err(|e| format!("Seek CD failed: {e}"))?;
    let mut cd = vec![0u8; cd_size as usize];
    file.read_exact(&mut cd)
        .map_err(|e| format!("Read CD failed: {e}"))?;

    let mut entries = Vec::with_capacity(entry_count);
    let mut cursor = 0usize;
    for _ in 0..entry_count {
        if cursor + 46 > cd.len() || &cd[cursor..cursor + 4] != b"PK\x01\x02" {
            return Err("Corrupt ZIP central directory entry".to_owned());
        }
        let compression = read_u16_le(&cd[cursor + 10..cursor + 12]);
        let crc32 = read_u32_le(&cd[cursor + 16..cursor + 20]);
        let compressed_size = read_u32_le(&cd[cursor + 20..cursor + 24]) as u64;
        let uncompressed_size = read_u32_le(&cd[cursor + 24..cursor + 28]) as u64;
        let name_len = read_u16_le(&cd[cursor + 28..cursor + 30]) as usize;
        let extra_len = read_u16_le(&cd[cursor + 30..cursor + 32]) as usize;
        let comment_len = read_u16_le(&cd[cursor + 32..cursor + 34]) as usize;
        let external_attr = read_u32_le(&cd[cursor + 38..cursor + 42]);
        let local_header_offset = read_u32_le(&cd[cursor + 42..cursor + 46]) as u64;

        let name_end = cursor + 46 + name_len;
        let next = name_end + extra_len + comment_len;
        if next > cd.len() {
            return Err("Truncated ZIP central directory metadata".to_owned());
        }
        let name = std::str::from_utf8(&cd[cursor + 46..name_end])
            .map_err(|_| "ZIP entry filename is not valid UTF-8".to_owned())?
            .to_owned();

        entries.push(ZipCentralEntry {
            name,
            compression,
            crc32,
            compressed_size,
            uncompressed_size,
            local_header_offset,
            external_attr,
        });
        cursor = next;
    }

    Ok(entries)
}

fn read_zip_entry_to_file(file: &mut File, entry: &ZipCentralEntry, dest_file: &Path) -> Result<u64, String> {
    // Reject Unix symlinks encoded in external_attr.
    let unix_mode = (entry.external_attr >> 16) & 0o170000;
    if unix_mode == 0o120000 {
        return Err(format!("Refused symlink entry in ZIP: {}", entry.name));
    }

    file.seek(SeekFrom::Start(entry.local_header_offset))
        .map_err(|e| format!("ZIP local header seek failed: {e}"))?;
    let mut local = [0u8; 30];
    file.read_exact(&mut local)
        .map_err(|e| format!("ZIP local header read failed: {e}"))?;
    if &local[0..4] != b"PK\x03\x04" {
        return Err("Invalid ZIP local file header signature".to_owned());
    }
    let local_name_len = read_u16_le(&local[26..28]) as u64;
    let local_extra_len = read_u16_le(&local[28..30]) as u64;
    let data_offset = entry
        .local_header_offset
        .saturating_add(30)
        .saturating_add(local_name_len)
        .saturating_add(local_extra_len);
    file.seek(SeekFrom::Start(data_offset))
        .map_err(|e| format!("ZIP data seek failed: {e}"))?;

    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest_file)
        .map_err(|e| format!("Failed creating ZIP output file: {e}"))?;

    let mut crc = Crc32Hasher::new();
    let mut written: u64 = 0;
    let mut buf = [0u8; 65_536];

    let limited = file.take(entry.compressed_size);
    match entry.compression {
        0 => {
            let mut reader = limited;
            loop {
                let n = reader.read(&mut buf).map_err(|e| format!("ZIP read failed: {e}"))?;
                if n == 0 {
                    break;
                }
                written = written.saturating_add(n as u64);
                if written > entry.uncompressed_size || written > MAX_UNPACKED_BYTES {
                    return Err("ZIP entry exceeded declared uncompressed size".to_owned());
                }
                crc.update(&buf[..n]);
                out.write_all(&buf[..n]).map_err(|e| format!("ZIP write failed: {e}"))?;
            }
        }
        8 => {
            let mut decoder = DeflateDecoder::new(limited);
            loop {
                let n = decoder.read(&mut buf).map_err(|e| format!("ZIP deflate failed: {e}"))?;
                if n == 0 {
                    break;
                }
                written = written.saturating_add(n as u64);
                if written > entry.uncompressed_size || written > MAX_UNPACKED_BYTES {
                    return Err("ZIP entry exceeded declared uncompressed size".to_owned());
                }
                crc.update(&buf[..n]);
                out.write_all(&buf[..n]).map_err(|e| format!("ZIP write failed: {e}"))?;
            }
        }
        method => {
            return Err(format!("Unsupported ZIP compression method {method}"));
        }
    }
    out.flush().map_err(|e| format!("ZIP flush failed: {e}"))?;

    if written != entry.uncompressed_size {
        return Err(format!(
            "ZIP entry '{}' truncated ({written} != {})",
            entry.name, entry.uncompressed_size
        ));
    }
    let actual_crc = crc.finalize();
    if actual_crc != entry.crc32 {
        return Err(format!("ZIP CRC-32 mismatch for '{}'", entry.name));
    }

    #[cfg(unix)]
    {
        let unix_perm = (entry.external_attr >> 16) & 0o777;
        let perm = if (unix_perm & 0o111) != 0 { 0o755 } else { 0o644 };
        fs::set_permissions(dest_file, fs::Permissions::from_mode(perm))
            .map_err(|e| format!("Failed setting permissions: {e}"))?;
    }

    Ok(written)
}

pub fn extract_zip_file(archive: &Path, dest: &Path) -> Result<usize, String> {
    fs::create_dir_all(dest).map_err(|e| format!("Failed creating ZIP destination: {e}"))?;
    let mut file = File::open(archive).map_err(|e| format!("Failed opening ZIP archive: {e}"))?;
    let entries = parse_zip_directory(&mut file)?;
    let mut total_bytes: u64 = 0;
    let mut extracted = 0usize;

    for entry in &entries {
        if entry.name.ends_with('/') {
            let trimmed = entry.name.trim_end_matches('/');
            if !trimmed.is_empty() && trimmed != "." {
                let rel = sanitize_rel_path(trimmed)?;
                let dir = ensure_safe_parent(dest, &rel)?;
                fs::create_dir_all(&dir).map_err(|e| format!("Failed creating ZIP dir: {e}"))?;
            }
            continue;
        }
        let rel = sanitize_rel_path(&entry.name)?;
        total_bytes = total_bytes.saturating_add(entry.uncompressed_size);
        if total_bytes > MAX_UNPACKED_BYTES {
            return Err("ZIP archive exceeds maximum unpacked size".to_owned());
        }
        let target = ensure_safe_parent(dest, &rel)?;
        if fs::symlink_metadata(&target).is_ok() {
            return Err(format!("Duplicate ZIP entry: {}", rel.display()));
        }
        read_zip_entry_to_file(&mut file, entry, &target)?;
        extracted += 1;
    }
    Ok(extracted)
}

/// Extract only specifically selected filenames (matched by exact basename, ignoring directory prefix)
/// from a ZIP archive directly into `dest` under `target_name`. Rejects missing or ambiguous matches.
pub fn extract_zip_selected(
    archive: &Path,
    dest: &Path,
    selections: &[(&[&str], &str)],
) -> Result<Vec<PathBuf>, String> {
    fs::create_dir_all(dest).map_err(|e| format!("Failed creating output dir: {e}"))?;
    let mut file = File::open(archive).map_err(|e| format!("Failed opening ZIP archive: {e}"))?;
    let entries = parse_zip_directory(&mut file)?;
    let mut total_bytes: u64 = 0;
    let mut out_paths = Vec::with_capacity(selections.len());

    for (candidate_names, output_name) in selections {
        let mut matched: Vec<&ZipCentralEntry> = Vec::new();
        for entry in &entries {
            if entry.name.ends_with('/') {
                continue;
            }
            let Ok(rel) = sanitize_rel_path(&entry.name) else {
                continue;
            };
            let Some(base) = rel.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if candidate_names.iter().any(|c| *c == base) {
                matched.push(entry);
            }
        }
        if matched.len() != 1 {
            return Err(format!(
                "Expected exactly one regular archive entry matching {:?}, found {}",
                candidate_names,
                matched.len()
            ));
        }
        let entry = matched[0];
        total_bytes = total_bytes.saturating_add(entry.uncompressed_size);
        if total_bytes > MAX_UNPACKED_BYTES {
            return Err("Selected ZIP entries exceed maximum permitted size".to_owned());
        }
        let target = dest.join(output_name);
        if target.exists() {
            let _ = fs::remove_file(&target);
        }
        read_zip_entry_to_file(&mut file, entry, &target)?;
        out_paths.push(target);
    }
    Ok(out_paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::{DeflateEncoder, GzEncoder};
    use flate2::Compression;

    fn make_tar_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (name, data) in entries {
            let mut hdr = [0u8; TAR_BLOCK];
            let nb = name.as_bytes();
            hdr[..nb.len()].copy_from_slice(nb);
            hdr[100..108].copy_from_slice(b"0000755\0");
            hdr[108..116].copy_from_slice(b"0000000\0");
            hdr[116..124].copy_from_slice(b"0000000\0");
            let sz = format!("{:011o}\0", data.len());
            hdr[124..136].copy_from_slice(sz.as_bytes());
            hdr[136..148].copy_from_slice(b"00000000000\0");
            hdr[156] = b'0';
            hdr[257..263].copy_from_slice(b"ustar\0");
            hdr[263..265].copy_from_slice(b"00");
            for b in &mut hdr[148..156] {
                *b = b' ';
            }
            let sum: u64 = hdr.iter().map(|&b| b as u64).sum();
            let cksum = format!("{sum:06o}\0 ");
            hdr[148..156].copy_from_slice(cksum.as_bytes());
            out.extend_from_slice(&hdr);
            out.extend_from_slice(data);
            let pad = (TAR_BLOCK - (data.len() % TAR_BLOCK)) % TAR_BLOCK;
            out.resize(out.len() + pad, 0);
        }
        out.resize(out.len() + TAR_BLOCK * 2, 0);
        out
    }

    fn make_zip_bytes(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for (name, data, deflate) in entries {
            let mut hasher = Crc32Hasher::new();
            hasher.update(data);
            let crc = hasher.finalize();
            let (method, payload): (u16, Vec<u8>) = if *deflate {
                let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
                enc.write_all(data).unwrap();
                (8, enc.finish().unwrap())
            } else {
                (0, data.to_vec())
            };
            let offset = out.len() as u32;
            let nb = name.as_bytes();
            // Local file header
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(nb);
            out.extend_from_slice(&payload);

            // Central directory header
            cd.extend_from_slice(b"PK\x01\x02");
            cd.extend_from_slice(&0x0314u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&((0o100755u32) << 16).to_le_bytes());
            cd.extend_from_slice(&offset.to_le_bytes());
            cd.extend_from_slice(nb);
        }
        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);
        // EOCD
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn tar_gz_extracts_valid_files_and_blocks_traversal() {
        let dir = std::env::temp_dir().join(format!("vg-targz-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let tar_bytes = make_tar_bytes(&[("engine/vidgrab-engine", b"rust-binary-payload")]);
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&tar_bytes).unwrap();
        let tgz_path = dir.join("bundle.tar.gz");
        fs::write(&tgz_path, gz.finish().unwrap()).unwrap();

        let dest = dir.join("out");
        extract_tar_gz_file(&tgz_path, &dest).unwrap();
        assert_eq!(fs::read(dest.join("engine/vidgrab-engine")).unwrap(), b"rust-binary-payload");

        let evil_tar = make_tar_bytes(&[("../escaped.txt", b"nope")]);
        let evil_path = dir.join("evil.tar");
        fs::write(&evil_path, evil_tar).unwrap();
        assert!(extract_tar_file(&evil_path, &dir.join("out2")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn zip_extracts_deflate_and_selected_entries_with_crc_verification() {
        let dir = std::env::temp_dir().join(format!("vg-zip-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let zip_bytes = make_zip_bytes(&[
            ("build/bin/ffmpeg.exe", b"fake-ffmpeg-pe-bytes", true),
            ("build/bin/ffprobe.exe", b"fake-ffprobe-pe-bytes", false),
            ("build/LICENSE", b"GPL-3.0-license-text", true),
        ]);
        let zip_path = dir.join("ffmpeg.zip");
        fs::write(&zip_path, &zip_bytes).unwrap();

        let full_dest = dir.join("full");
        assert_eq!(extract_zip_file(&zip_path, &full_dest).unwrap(), 3);
        assert_eq!(
            fs::read(full_dest.join("build/bin/ffmpeg.exe")).unwrap(),
            b"fake-ffmpeg-pe-bytes"
        );

        let sel_dest = dir.join("selected");
        extract_zip_selected(
            &zip_path,
            &sel_dest,
            &[
                (&["ffmpeg.exe"], "ffmpeg.exe"),
                (&["ffprobe.exe"], "ffprobe.exe"),
                (&["LICENSE", "LICENSE.txt"], "GPLv3.ffmpeg.txt"),
            ],
        )
        .unwrap();
        assert_eq!(fs::read(sel_dest.join("ffmpeg.exe")).unwrap(), b"fake-ffmpeg-pe-bytes");
        assert_eq!(fs::read(sel_dest.join("ffprobe.exe")).unwrap(), b"fake-ffprobe-pe-bytes");
        assert_eq!(fs::read(sel_dest.join("GPLv3.ffmpeg.txt")).unwrap(), b"GPL-3.0-license-text");

        let _ = fs::remove_dir_all(&dir);
    }
}
