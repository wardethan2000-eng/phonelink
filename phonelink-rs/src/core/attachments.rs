//! Where attachment files live on disk (same paths as the Python app, so the
//! caches are shared).
//!
//! Inline images arrive as small thumbnails. The full-resolution file comes
//! from the phone on request (`requestAttachmentFile` → `attachmentReceived`)
//! and is kept in `~/.cache/phonelink/attachments_full/<uid><ext>`, recorded
//! on the attachment as `fullPath`.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::models::Attachment;
use super::settings::home_dir;

/// Maximum disk size kept in `attachments_full` before oldest files are pruned
/// (512 MB; pruned down to 80% once exceeded).
pub const FULL_CACHE_MAX_BYTES: u64 = 512 * 1024 * 1024;

/// `$XDG_CACHE_HOME/phonelink/attachments_full`, else `~/.cache/…`.
pub fn full_cache_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home_dir().join(".cache"));
    base.join("phonelink").join("attachments_full")
}

/// Largest picture the app will decode: 80 megapixels (about 320 MB of
/// pixels), more than a 50 MP phone photo. Anyone can text a tiny PNG that
/// claims 30000 × 30000; some loaders decode the whole thing before scaling.
pub const MAX_IMAGE_PIXELS: i64 = 80_000_000;
/// Widest aspect ratio decoded, so scaling to fit can't blow up one side.
pub const MAX_IMAGE_ASPECT: i64 = 50;

/// Whether a picture with this header size is safe to decode.
pub fn safe_image_size(w: i32, h: i32) -> bool {
    let (w, h) = (i64::from(w), i64::from(h));
    w > 0 && h > 0 && w * h <= MAX_IMAGE_PIXELS && w.max(h) <= w.min(h) * MAX_IMAGE_ASPECT
}

/// Whether `path` is a file the app made itself: inside the private scratch
/// folder or the full-size picture cache, after resolving symlinks.
pub fn is_app_file(path: &Path) -> bool {
    is_app_file_in(&[super::private_tmp::base_dir(), full_cache_dir()], path)
}

fn is_app_file_in(dirs: &[PathBuf], path: &Path) -> bool {
    let Ok(real) = path.canonicalize() else {
        return false;
    };
    dirs.iter().filter_map(|d| d.canonicalize().ok()).any(|d| real.starts_with(&d) && real != d)
}

/// Extension for the image types MMS carries (Python `_attachment_ext`).
pub fn image_ext(mime_type: &str) -> &'static str {
    match mime_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => ".jpg",
        "image/png" => ".png",
        "image/gif" => ".gif",
        "image/webp" => ".webp",
        "image/heic" => ".heic",
        "image/heif" => ".heif",
        // Other files keep a type players and viewers know them by.
        "video/mp4" => ".mp4",
        "video/quicktime" => ".mov",
        "video/webm" => ".webm",
        "video/3gpp" => ".3gp",
        "audio/mpeg" => ".mp3",
        "audio/mp4" | "audio/x-m4a" => ".m4a",
        "audio/aac" => ".aac",
        "audio/ogg" | "audio/opus" => ".ogg",
        "audio/amr" => ".amr",
        "audio/wav" | "audio/x-wav" => ".wav",
        "application/pdf" => ".pdf",
        "text/vcard" | "text/x-vcard" => ".vcf",
        _ => "",
    }
}

/// Python `_sanitize_name`: alphanumerics and `-_.`; anything else is `_`.
pub fn sanitize_name(text: &str) -> String {
    let cleaned: String =
        text.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect();
    let trimmed = cleaned.trim_matches(|c| c == '.' || c == '_');
    if trimmed.is_empty() { "attachment".into() } else { trimmed.to_string() }
}

pub fn is_image(att: &Attachment) -> bool {
    att.mime_type.starts_with("image")
}

/// The attachment's stable id: its unique identifier, else its part id.
pub fn attachment_key(att: &Attachment) -> String {
    let uid = att.unique_identifier.trim();
    if !uid.is_empty() {
        uid.to_string()
    } else if att.part_id != 0 {
        att.part_id.to_string()
    } else {
        String::new()
    }
}

/// Where the full file for this attachment goes in `dir`.
pub fn full_cache_path_in(dir: &Path, att: &Attachment) -> Option<PathBuf> {
    let key = attachment_key(att);
    if key.is_empty() {
        return None;
    }
    Some(dir.join(format!("{}{}", sanitize_name(&key), image_ext(&att.mime_type))))
}

/// The full-resolution file, if we already have it.
pub fn existing_full_in(dir: &Path, att: &Attachment) -> Option<PathBuf> {
    if let Some(p) = att.extra.get("fullPath").and_then(|v| v.as_str()).map(PathBuf::from)
        && p.is_file()
    {
        return Some(p);
    }
    full_cache_path_in(dir, att).filter(|p| p.is_file())
}

/// Does a file the phone sent (`attachmentReceived(path, name)`) belong to
/// this attachment? As Python: the name is its unique identifier or its file
/// name.
pub fn received_matches(att: &Attachment, file_name: &str) -> bool {
    !file_name.is_empty() && (att.unique_identifier == file_name || att.file_name == file_name)
}

/// Fast pure-Rust header reader for common image formats (PNG, JPEG with EXIF
/// orientation, WebP, GIF, BMP). Avoids spawning external sandboxed image
/// loaders (`gdk-pixbuf` / Glycin) just to read pixel dimensions.
pub fn image_dimensions_from_file(path: &Path) -> Option<(i32, i32)> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = vec![0u8; 64 * 1024];
    let n = read_up_to(&mut f, &mut buf).ok()?;
    if n < 10 {
        return None;
    }
    if let Some(dims) = image_dimensions_from_bytes(&buf[..n]) {
        return Some(dims);
    }
    // JPEGs with large EXIF/ICC profiles can put SOF past 64 KB; try up to 256 KB.
    if n == buf.len() && buf[0] == 0xFF && buf[1] == 0xD8 {
        buf.resize(256 * 1024, 0);
        let extra = read_up_to(&mut f, &mut buf[n..]).ok()?;
        return image_dimensions_from_bytes(&buf[..n + extra]);
    }
    None
}

fn read_up_to(f: &mut std::fs::File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        match f.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(k) => total += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(total)
}

/// Parse pixel `(width, height)` from image header bytes (applying JPEG EXIF
/// 90°/270° orientation swaps so layout matches the rotated pixels).
pub fn image_dimensions_from_bytes(data: &[u8]) -> Option<(i32, i32)> {
    if data.len() >= 24 && &data[0..8] == b"\x89PNG\r\n\x1a\n" && &data[12..16] == b"IHDR" {
        let w = i32::try_from(u32::from_be_bytes([data[16], data[17], data[18], data[19]])).ok()?;
        let h = i32::try_from(u32::from_be_bytes([data[20], data[21], data[22], data[23]])).ok()?;
        return (w > 0 && h > 0).then_some((w, h));
    }
    if data.len() >= 10 && (&data[0..6] == b"GIF87a" || &data[0..6] == b"GIF89a") {
        let w = i32::from(u16::from_le_bytes([data[6], data[7]]));
        let h = i32::from(u16::from_le_bytes([data[8], data[9]]));
        return (w > 0 && h > 0).then_some((w, h));
    }
    if data.len() >= 25 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return webp_dimensions(data);
    }
    if data.len() >= 26 && &data[0..2] == b"BM" {
        let w = i32::from_le_bytes([data[18], data[19], data[20], data[21]]);
        let h = i32::from_le_bytes([data[22], data[23], data[24], data[25]]).saturating_abs();
        return (w > 0 && h > 0).then_some((w, h));
    }
    if data.len() >= 4 && data[0] == 0xFF && data[1] == 0xD8 {
        return jpeg_dimensions(data);
    }
    None
}

fn webp_dimensions(data: &[u8]) -> Option<(i32, i32)> {
    match &data[12..16] {
        b"VP8 " if data.len() >= 30 && data[23..26] == [0x9d, 0x01, 0x2a] => {
            let w = i32::from(u16::from_le_bytes([data[26], data[27]]) & 0x3fff);
            let h = i32::from(u16::from_le_bytes([data[28], data[29]]) & 0x3fff);
            (w > 0 && h > 0).then_some((w, h))
        }
        b"VP8L" if data.len() >= 25 && data[20] == 0x2f => {
            let bits = u32::from_le_bytes([data[21], data[22], data[23], data[24]]);
            let w = ((bits & 0x3fff) + 1) as i32;
            let h = (((bits >> 14) & 0x3fff) + 1) as i32;
            Some((w, h))
        }
        b"VP8X" if data.len() >= 30 => {
            let w = (i32::from(data[24]) | (i32::from(data[25]) << 8) | (i32::from(data[26]) << 16)) + 1;
            let h = (i32::from(data[27]) | (i32::from(data[28]) << 8) | (i32::from(data[29]) << 16)) + 1;
            Some((w, h))
        }
        _ => None,
    }
}

fn jpeg_dimensions(data: &[u8]) -> Option<(i32, i32)> {
    let mut i = 2;
    let mut swap_wh = false;
    while i + 1 < data.len() {
        if data[i] != 0xFF {
            i += 1;
            continue;
        }
        while i < data.len() && data[i] == 0xFF {
            i += 1;
        }
        if i >= data.len() {
            break;
        }
        let marker = data[i];
        i += 1;
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        if i + 2 > data.len() {
            break;
        }
        let seg_len = usize::from(u16::from_be_bytes([data[i], data[i + 1]]));
        if seg_len < 2 || i + seg_len > data.len() {
            break;
        }
        let body = &data[i + 2..i + seg_len];
        if marker == 0xE1 && body.len() >= 14 && &body[0..6] == b"Exif\0\0" {
            if let Some(orient) = exif_orientation(&body[6..]) {
                swap_wh = matches!(orient, 5..=8);
            }
        } else if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) && body.len() >= 5 {
            let h = i32::from(u16::from_be_bytes([body[1], body[2]]));
            let w = i32::from(u16::from_be_bytes([body[3], body[4]]));
            if w > 0 && h > 0 {
                return Some(if swap_wh { (h, w) } else { (w, h) });
            }
            return None;
        }
        i += seg_len;
    }
    None
}

fn exif_orientation(tiff: &[u8]) -> Option<u16> {
    if tiff.len() < 8 {
        return None;
    }
    let le = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |off: usize| -> Option<u16> {
        let b = tiff.get(off..off + 2)?;
        Some(if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) })
    };
    let u32_at = |off: usize| -> Option<u32> {
        let b = tiff.get(off..off + 4)?;
        Some(if le {
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        } else {
            u32::from_be_bytes([b[0], b[1], b[2], b[3]])
        })
    };
    if u16_at(2)? != 42 {
        return None;
    }
    let ifd = usize::try_from(u32_at(4)?).ok()?;
    let count = usize::from(u16_at(ifd)?).min(128);
    for idx in 0..count {
        let entry = ifd.checked_add(2)?.checked_add(idx.checked_mul(12)?)?;
        if u16_at(entry)? == 0x0112 && u16_at(entry + 2)? == 3 {
            return u16_at(entry + 8);
        }
    }
    None
}

/// Remove the oldest cached attachment files when `dir` exceeds `max_bytes`,
/// bringing it down to 80% of `max_bytes`. Returns how many files were removed.
pub fn prune_cache_in(dir: &Path, max_bytes: u64) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut files: Vec<(PathBuf, u64, SystemTime)> = entries
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            Some((e.path(), meta.len(), modified))
        })
        .collect();
    let mut total: u64 = files.iter().map(|(_, len, _)| *len).sum();
    if total <= max_bytes {
        return 0;
    }
    let target = (max_bytes / 5) * 4;
    files.sort_by_key(|(_, _, mtime)| *mtime);
    let mut removed = 0usize;
    for (path, len, _) in files {
        if total <= target {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_match_python() {
        let att = Attachment {
            part_id: 9,
            mime_type: "image/jpeg".into(),
            unique_identifier: "PART 1/x".into(),
            ..Default::default()
        };
        let dir = Path::new("/c");
        assert_eq!(full_cache_path_in(dir, &att).unwrap(), Path::new("/c/PART_1_x.jpg"));
        let by_part = Attachment { part_id: 9, mime_type: "image/png".into(), ..Default::default() };
        assert_eq!(full_cache_path_in(dir, &by_part).unwrap(), Path::new("/c/9.png"));
        assert!(full_cache_path_in(dir, &Attachment::default()).is_none());
        assert_eq!(sanitize_name("..__"), "attachment");
    }

    #[test]
    fn huge_or_extreme_pictures_are_not_decoded() {
        assert!(safe_image_size(4000, 3000));
        assert!(safe_image_size(8160, 6120));
        assert!(!safe_image_size(30000, 30000));
        assert!(!safe_image_size(1_000_000, 1));
        assert!(!safe_image_size(0, 10));
        assert!(!safe_image_size(-5, 10));
        assert!(!safe_image_size(i32::MAX, i32::MAX));
    }

    #[test]
    fn only_the_apps_own_files_count() {
        let t = tempfile::tempdir().unwrap();
        let ours = t.path().join("cache");
        std::fs::create_dir(&ours).unwrap();
        let inside = ours.join("a.jpg");
        std::fs::write(&inside, b"x").unwrap();
        let secret = t.path().join("id_ed25519");
        std::fs::write(&secret, b"key").unwrap();
        let dirs = [ours.clone()];
        assert!(is_app_file_in(&dirs, &inside));
        assert!(!is_app_file_in(&dirs, &secret));
        assert!(!is_app_file_in(&dirs, &ours.join("..").join("id_ed25519")));
        let link = ours.join("link.jpg");
        std::os::unix::fs::symlink(&secret, &link).unwrap();
        assert!(!is_app_file_in(&dirs, &link));
    }

    #[test]
    fn fast_header_reader_handles_common_image_formats() {
        // PNG 640x480
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&640u32.to_be_bytes());
        png.extend_from_slice(&480u32.to_be_bytes());
        assert_eq!(image_dimensions_from_bytes(&png), Some((640, 480)));

        // GIF 320x240
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&320u16.to_le_bytes());
        gif.extend_from_slice(&240u16.to_le_bytes());
        assert_eq!(image_dimensions_from_bytes(&gif), Some((320, 240)));

        // WebP VP8L 100x200
        let mut webp = b"RIFF\x00\x00\x00\x00WEBPVP8L\x05\x00\x00\x00\x2f".to_vec();
        let bits: u32 = (100 - 1) | ((200 - 1) << 14);
        webp.extend_from_slice(&bits.to_le_bytes());
        assert_eq!(image_dimensions_from_bytes(&webp), Some((100, 200)));

        // JPEG 4000x3000 with EXIF orientation 6 (90° clockwise -> 3000x4000)
        let mut jpg = vec![0xFF, 0xD8];
        let mut exif = b"Exif\0\0II".to_vec();
        exif.extend_from_slice(&42u16.to_le_bytes());
        exif.extend_from_slice(&8u32.to_le_bytes());
        exif.extend_from_slice(&1u16.to_le_bytes()); // 1 IFD entry
        exif.extend_from_slice(&0x0112u16.to_le_bytes()); // Orientation
        exif.extend_from_slice(&3u16.to_le_bytes()); // SHORT
        exif.extend_from_slice(&1u32.to_le_bytes()); // count
        exif.extend_from_slice(&6u16.to_le_bytes()); // Rotate 90 CW
        exif.extend_from_slice(&0u16.to_le_bytes());
        jpg.extend_from_slice(&[0xFF, 0xE1]);
        jpg.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        jpg.extend_from_slice(&exif);
        jpg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x0B, 8]);
        jpg.extend_from_slice(&3000u16.to_be_bytes()); // height
        jpg.extend_from_slice(&4000u16.to_be_bytes()); // width
        jpg.extend_from_slice(&[0, 0, 0, 0]);
        assert_eq!(image_dimensions_from_bytes(&jpg), Some((3000, 4000)));
    }

    #[test]
    fn prune_cache_drops_oldest_when_over_budget() {
        let t = tempfile::tempdir().unwrap();
        let old = t.path().join("old.jpg");
        let mid = t.path().join("mid.jpg");
        let fresh = t.path().join("fresh.jpg");
        std::fs::write(&old, vec![0u8; 60]).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(15));
        std::fs::write(&mid, vec![0u8; 60]).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(15));
        std::fs::write(&fresh, vec![0u8; 60]).unwrap();
        // Total 180 > 100 -> prune down to <= 80 (removes old + mid, keeps fresh).
        assert_eq!(prune_cache_in(t.path(), 100), 2);
        assert!(!old.exists() && !mid.exists() && fresh.exists());
        assert_eq!(prune_cache_in(t.path(), 100), 0);
    }
}
