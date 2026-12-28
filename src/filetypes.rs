//! Pure file-type classification, `raw.<ext>` naming extension choice, and bounded
//! magic/container/text/SVG/HTML/executable validation. Std-only so HTTP-only builds
//! share the exact same tables without `zip` or `flate2`.

use std::io::{self, Cursor, Read, Seek, SeekFrom};

use crate::util::media_type_essence;

/// Independent downloadable file buckets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileBucket {
    Documents,
    RiskyDocuments,
    Attachments,
}

/// Saved-file validation failure class, mapped by caller to linked warnings or Seed codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileValidationError {
    /// Empty body or failed extension magic/container/text/SVG check.
    TypeMismatch,
    /// Leading bytes look like an HTML document.
    HtmlContent,
    /// Executable Content-Type, magic, package marker, or excluded final URL extension.
    ExecutableContent,
}

const COMPOUND_EXTENSIONS: [&str; 4] = ["tar.gz", "tar.bz2", "tar.xz", "tar.zst"];

const DOCUMENT_EXTENSIONS: &[&str] = &["pdf", "csv", "epub", "txt"];
const RISKY_DOCUMENT_EXTENSIONS: &[&str] = &[
    "doc", "docx", "docm", "xls", "xlsx", "xlsm", "ppt", "pptx", "pptm", "odt", "ods", "odp", "rtf",
];
const ATTACHMENT_EXTENSIONS: &[&str] = &[
    "zip", "tar", "gz", "tgz", "bz2", "xz", "7z", "rar", "zst", "tar.gz", "tar.bz2", "tar.xz",
    "tar.zst", "png", "jpg", "jpeg", "gif", "webp", "svg", "avif", "bmp", "ico", "tif", "tiff",
    "mp3", "mp4", "m4a", "wav", "ogg", "webm", "mov", "avi", "mkv", "flac", "woff", "woff2", "ttf",
    "otf",
];
const EXCLUDED_EXTENSIONS: &[&str] = &[
    "dmg", "exe", "msi", "pkg", "appx", "msix", "deb", "rpm", "apk", "appimage", "snap", "flatpak",
    "iso", "bat", "cmd", "com", "scr", "ps1", "psm1", "sh", "bash", "zsh", "run", "vbs", "jar",
    "ipa", "dll", "so", "dylib",
];

const EXECUTABLE_CONTENT_TYPES: &[&str] = &[
    "application/x-msdownload",
    "application/x-dosexec",
    "application/vnd.microsoft.portable-executable",
    "application/x-executable",
    "application/x-elf",
    "application/x-mach-binary",
    "application/x-msi",
    "application/x-apple-diskimage",
    "application/vnd.debian.binary-package",
    "application/x-deb",
    "application/x-rpm",
    "application/x-redhat-package-manager",
    "application/vnd.android.package-archive",
    "application/java-archive",
    "application/x-java-archive",
    "application/x-sh",
    "application/x-shellscript",
    "text/x-shellscript",
    "application/x-bat",
    "application/x-iso9660-image",
    "application/x-squashfs",
];

const MAX_CD_BYTES: u64 = 16 * 1024 * 1024;
const MAX_EOCD_TAIL: u64 = 65_557;
const MAX_SVG_PREFIX: u64 = 64 * 1024;
const MAX_HTML_PREFIX: u64 = 4096;
const MAX_PE_LFANEW: u64 = 1024 * 1024;

pub(crate) fn bucket_for_extension(ext: &str) -> Option<FileBucket> {
    let ext = ext.to_ascii_lowercase();
    let ext = ext.as_str();
    if DOCUMENT_EXTENSIONS.contains(&ext) {
        Some(FileBucket::Documents)
    } else if RISKY_DOCUMENT_EXTENSIONS.contains(&ext) {
        Some(FileBucket::RiskyDocuments)
    } else if ATTACHMENT_EXTENSIONS.contains(&ext) {
        Some(FileBucket::Attachments)
    } else {
        None
    }
}

pub(crate) fn is_excluded_extension(ext: &str) -> bool {
    let ext = ext.to_ascii_lowercase();
    EXCLUDED_EXTENSIONS.contains(&ext.as_str())
}

pub(crate) fn is_non_page_extension(ext: &str) -> bool {
    bucket_for_extension(ext).is_some() || is_excluded_extension(ext)
}

pub(crate) fn path_extension(path: &str) -> Option<String> {
    let decoded = decoded_last_segment(path);
    let lower = decoded.to_ascii_lowercase();
    for compound in COMPOUND_EXTENSIONS {
        if lower.len() > compound.len()
            && lower.ends_with(compound)
            && lower.as_bytes()[lower.len() - compound.len() - 1] == b'.'
        {
            return Some(compound.to_string());
        }
    }
    lower.rsplit_once('.').and_then(|(_, ext)| {
        if ext.is_empty() {
            None
        } else {
            Some(ext.to_string())
        }
    })
}

pub(crate) fn decoded_last_segment(path: &str) -> String {
    let raw = path.rsplit('/').next().unwrap_or("");
    String::from_utf8_lossy(&percent_decode(raw)).into_owned()
}

pub(crate) fn raw_extension_for_seed(path: &str, content_type: Option<&str>) -> String {
    if let Some(ext) = path_extension(path)
        && bucket_for_extension(&ext).is_some()
    {
        return ext;
    }
    let essence = content_type.map(media_type_essence).unwrap_or_default();
    let mapped = match essence.as_str() {
        "application/pdf" => "pdf",
        "text/csv" => "csv",
        "application/epub+zip" => "epub",
        "text/plain" => "txt",
        "application/msword" => "doc",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => "docx",
        "application/vnd.ms-word.document.macroenabled.12" => "docm",
        "application/vnd.ms-excel" => "xls",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => "xlsx",
        "application/vnd.ms-excel.sheet.macroenabled.12" => "xlsm",
        "application/vnd.ms-powerpoint" => "ppt",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => "pptx",
        "application/vnd.ms-powerpoint.presentation.macroenabled.12" => "pptm",
        "application/vnd.oasis.opendocument.text" => "odt",
        "application/vnd.oasis.opendocument.spreadsheet" => "ods",
        "application/vnd.oasis.opendocument.presentation" => "odp",
        "application/rtf" | "text/rtf" => "rtf",
        "application/zip" => "zip",
        "application/x-tar" => "tar",
        "application/gzip" | "application/x-gzip" => "gz",
        "application/x-bzip2" => "bz2",
        "application/x-xz" => "xz",
        "application/x-7z-compressed" => "7z",
        "application/vnd.rar" | "application/x-rar-compressed" => "rar",
        "application/zstd" => "zst",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "image/avif" => "avif",
        "image/bmp" => "bmp",
        "image/x-icon" | "image/vnd.microsoft.icon" => "ico",
        "image/tiff" => "tiff",
        "audio/mpeg" => "mp3",
        "video/mp4" => "mp4",
        "audio/mp4" | "audio/x-m4a" => "m4a",
        "audio/wav" | "audio/x-wav" | "audio/wave" => "wav",
        "audio/ogg" | "application/ogg" => "ogg",
        "video/webm" | "audio/webm" => "webm",
        "video/quicktime" => "mov",
        "video/x-msvideo" => "avi",
        "video/x-matroska" => "mkv",
        "audio/flac" | "audio/x-flac" => "flac",
        "font/woff" => "woff",
        "font/woff2" => "woff2",
        "font/ttf" => "ttf",
        "font/otf" => "otf",
        "application/json" => "json",
        "application/xml" | "text/xml" => "xml",
        "application/yaml" | "text/yaml" => "yaml",
        "application/toml" => "toml",
        _ => "bin",
    };
    mapped.to_string()
}

pub(crate) fn is_safe_raw_extension(ext: &str) -> bool {
    if ext.is_empty() || ext.len() > 32 || matches!(ext, "html" | "htm" | "xhtml" | "md") {
        return false;
    }
    ext.split('.').all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

pub(crate) fn is_executable_content_type(essence: &str) -> bool {
    EXECUTABLE_CONTENT_TYPES.contains(&essence)
}

pub(crate) fn has_html_signature(prefix: &[u8]) -> bool {
    let slice = &prefix[..prefix.len().min(MAX_HTML_PREFIX as usize)];
    let mut pos = if slice.starts_with(b"\xEF\xBB\xBF") {
        3
    } else {
        0
    };
    while pos < slice.len() && slice[pos].is_ascii_whitespace() {
        pos += 1;
    }
    let rest = &slice[pos..];
    const DOCTYPE: &[u8] = b"<!doctype html";
    let doctype = rest.len() >= DOCTYPE.len()
        && rest[..DOCTYPE.len()].eq_ignore_ascii_case(DOCTYPE)
        && rest
            .get(DOCTYPE.len())
            .is_none_or(|b| b.is_ascii_whitespace() || *b == b'>');
    let tag = |name: &[u8]| {
        rest.len() > name.len()
            && rest[..name.len()].eq_ignore_ascii_case(name)
            && (rest[name.len()].is_ascii_whitespace()
                || rest[name.len()] == b'/'
                || rest[name.len()] == b'>')
    };
    doctype || tag(b"<html") || tag(b"<body")
}

pub(crate) fn has_svg_root(prefix: &[u8]) -> bool {
    let slice = &prefix[..prefix.len().min(MAX_SVG_PREFIX as usize)];
    let mut pos = if slice.starts_with(b"\xEF\xBB\xBF") {
        3
    } else {
        0
    };
    let mut doctype_seen = false;
    loop {
        while pos < slice.len() && slice[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let rest = &slice[pos..];
        if rest.starts_with(b"<?") {
            match find_subslice(rest, b"?>") {
                Some(end) => {
                    pos += end + 2;
                    continue;
                }
                None => return false,
            }
        }
        if rest.starts_with(b"<!--") {
            match find_subslice(rest, b"-->") {
                Some(end) => {
                    pos += end + 3;
                    continue;
                }
                None => return false,
            }
        }
        if rest.starts_with(b"<!DOCTYPE") {
            if doctype_seen {
                return false;
            }
            let after = &rest[9..];
            if after.first().is_none_or(|b| !b.is_ascii_whitespace()) {
                return false;
            }
            let ws_trimmed = after.iter().position(|b| !b.is_ascii_whitespace());
            let Some(name_start_rel) = ws_trimmed else {
                return false;
            };
            let doctype_body = &after[name_start_rel..];
            if !doctype_body.starts_with(b"svg")
                || doctype_body
                    .get(3)
                    .is_none_or(|b| !(b.is_ascii_whitespace() || *b == b'>' || *b == b'['))
            {
                return false;
            }
            let mut depth = 0usize;
            let mut quote: Option<u8> = None;
            let mut closed_at = None;
            for (idx, &byte) in doctype_body.iter().enumerate() {
                if let Some(q) = quote {
                    if byte == q {
                        quote = None;
                    }
                    continue;
                }
                match byte {
                    b'\'' | b'"' => quote = Some(byte),
                    b'[' => depth += 1,
                    b']' => depth = depth.saturating_sub(1),
                    b'>' if depth == 0 => {
                        closed_at = Some(idx + 1);
                        break;
                    }
                    _ => {}
                }
            }
            let Some(end_rel) = closed_at else {
                return false;
            };
            pos += 9 + name_start_rel + end_rel;
            doctype_seen = true;
            continue;
        }
        break;
    }
    slice.get(pos..).is_some_and(|rest| {
        rest.starts_with(b"<svg")
            && rest
                .get(4)
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/')
    })
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

pub(crate) fn validate_image_magic(extension: &str, bytes: &[u8]) -> bool {
    let len = bytes.len() as u64;
    let prefix = &bytes[..bytes.len().min(MAX_HTML_PREFIX as usize)];
    if has_html_signature(prefix) {
        return false;
    }
    let mut reader = Cursor::new(bytes);
    if has_executable_magic(&mut reader, len, prefix) {
        return false;
    }
    validate_extension_format(extension, &mut reader, len).unwrap_or(false)
}

pub(crate) fn validate_file_reader<R: Read + Seek>(
    ext: &str,
    final_url_path: &str,
    content_type: Option<&str>,
    reader: &mut R,
    len: u64,
) -> Result<(), FileValidationError> {
    if len == 0 {
        return Err(FileValidationError::TypeMismatch);
    }
    let prefix = read_prefix(reader, MAX_HTML_PREFIX.min(len))
        .map_err(|_| FileValidationError::TypeMismatch)?;
    if has_html_signature(&prefix) {
        return Err(FileValidationError::HtmlContent);
    }
    if executable_guard_hit(ext, final_url_path, content_type, reader, len, &prefix) {
        return Err(FileValidationError::ExecutableContent);
    }
    if validate_extension_format(ext, reader, len).unwrap_or(false) {
        Ok(())
    } else {
        Err(FileValidationError::TypeMismatch)
    }
}

fn executable_guard_hit<R: Read + Seek>(
    ext: &str,
    final_url_path: &str,
    content_type: Option<&str>,
    reader: &mut R,
    len: u64,
    prefix: &[u8],
) -> bool {
    if path_extension(final_url_path).is_some_and(|ext| is_excluded_extension(&ext)) {
        return true;
    }
    if content_type
        .map(media_type_essence)
        .is_some_and(|essence| is_executable_content_type(&essence))
    {
        return true;
    }
    if has_executable_magic(reader, len, prefix) {
        return true;
    }
    // Android/executable ZIP markers apply only to extensionless `bin` saves, never plain `.zip`.
    if ext.eq_ignore_ascii_case("bin")
        && let Some(zip) = inspect_zip(reader, len)
        && (zip.has_android_manifest || zip.has_classes_dex)
    {
        return true;
    }
    false
}

fn has_executable_magic<R: Read + Seek>(reader: &mut R, len: u64, prefix: &[u8]) -> bool {
    if prefix.starts_with(b"\x7FELF")
        || prefix.starts_with(b"\xED\xAB\xEE\xDB")
        || prefix.starts_with(b"hsqs")
        || prefix.starts_with(b"sqsh")
        || [
            b"\xFE\xED\xFA\xCE",
            b"\xCE\xFA\xED\xFE",
            b"\xFE\xED\xFA\xCF",
            b"\xCF\xFA\xED\xFE",
            b"\xCA\xFE\xBA\xBE",
        ]
        .iter()
        .any(|magic| prefix.starts_with(&magic[..]))
    {
        return true;
    }
    if prefix.len() >= 64
        && prefix.starts_with(b"MZ")
        && let Some(raw) = prefix
            .get(0x3c..0x40)
            .and_then(|b| b.try_into().ok())
            .map(u32::from_le_bytes)
    {
        let pe_offset = u64::from(raw);
        if pe_offset < MAX_PE_LFANEW
            && pe_offset.checked_add(4).is_some_and(|end| end <= len)
            && read_exact_at(reader, pe_offset, 4).is_some_and(|sig| sig == b"PE\0\0")
        {
            return true;
        }
    }
    if prefix.len() >= 24
        && prefix.starts_with(b"!<arch>\n")
        && let Some(name_field) = prefix.get(8..24)
    {
        let end = name_field
            .iter()
            .rposition(|b| *b != b' ')
            .map_or(0, |idx| idx + 1);
        if &name_field[..end] == b"debian-binary" {
            return true;
        }
    }
    len >= 32_774 && read_exact_at(reader, 32_769, 5).is_some_and(|sig| sig == b"CD001")
}

fn read_prefix<R: Read + Seek>(reader: &mut R, limit: u64) -> io::Result<Vec<u8>> {
    reader.seek(SeekFrom::Start(0))?;
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    while (out.len() as u64) < limit {
        let want = limit.saturating_sub(out.len() as u64).min(buf.len() as u64) as usize;
        let n = reader.read(&mut buf[..want])?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

fn read_exact_at<R: Read + Seek>(reader: &mut R, offset: u64, count: usize) -> Option<Vec<u8>> {
    reader.seek(SeekFrom::Start(offset)).ok()?;
    let mut buf = vec![0u8; count];
    reader.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn le_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    bytes
        .get(offset..offset + 2)
        .and_then(|b| b.try_into().ok())
        .map(u16::from_le_bytes)
}

fn le_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    bytes
        .get(offset..offset + 4)
        .and_then(|b| b.try_into().ok())
        .map(u32::from_le_bytes)
}

struct ZipFirstEntry {
    name_is_mimetype: bool,
    method: u16,
    flags: u16,
    comp_size: u64,
    uncomp_size: u64,
    data_offset: u64,
}

#[derive(Default)]
struct ZipInspection {
    first: Option<ZipFirstEntry>,
    has_content_types: bool,
    has_word_document: bool,
    has_xl_workbook: bool,
    has_ppt_presentation: bool,
    has_vba_project: bool,
    has_android_manifest: bool,
    has_classes_dex: bool,
}

fn inspect_zip<R: Read + Seek>(reader: &mut R, len: u64) -> Option<ZipInspection> {
    if len < 22 {
        return None;
    }
    let tail_len = len.min(MAX_EOCD_TAIL);
    let tail_offset = len - tail_len;
    let tail = read_exact_at(reader, tail_offset, tail_len as usize)?;
    let candidates: Vec<usize> = (0..tail.len().saturating_sub(3))
        .rev()
        .filter(|&i| tail[i..].starts_with(b"PK\x05\x06"))
        .collect();
    for pos in candidates {
        if pos + 22 > tail.len() {
            continue;
        }
        let disk = le_u16(&tail, pos + 4)?;
        let cd_disk = le_u16(&tail, pos + 6)?;
        let disk_entries = le_u16(&tail, pos + 8)?;
        let total_entries = le_u16(&tail, pos + 10)?;
        let cd_size = u64::from(le_u32(&tail, pos + 12)?);
        let cd_offset = u64::from(le_u32(&tail, pos + 16)?);
        let comment_len = usize::from(le_u16(&tail, pos + 20)?);
        if disk != 0 || cd_disk != 0 || disk_entries != total_entries || total_entries == 0xFFFF {
            continue;
        }
        if pos + 22 + comment_len != tail.len() || cd_size > MAX_CD_BYTES {
            continue;
        }
        let eocd_file_offset = tail_offset + pos as u64;
        if cd_offset
            .checked_add(cd_size)
            .is_none_or(|end| end > len || end > eocd_file_offset)
        {
            continue;
        }
        return scan_central_directory(reader, len, cd_offset, cd_size, total_entries);
    }
    None
}

fn scan_central_directory<R: Read + Seek>(
    reader: &mut R,
    len: u64,
    cd_offset: u64,
    cd_size: u64,
    total_entries: u16,
) -> Option<ZipInspection> {
    let end = cd_offset.checked_add(cd_size)?;
    let mut cursor = cd_offset;
    let mut summary = ZipInspection::default();
    for index in 0..total_entries {
        if cursor.checked_add(46)? > end {
            return None;
        }
        let hdr = read_exact_at(reader, cursor, 46)?;
        if !hdr.starts_with(b"PK\x01\x02") {
            return None;
        }
        let flags = le_u16(&hdr, 8)?;
        let method = le_u16(&hdr, 10)?;
        let comp_size = u64::from(le_u32(&hdr, 20)?);
        let uncomp_size = u64::from(le_u32(&hdr, 24)?);
        let name_len = u64::from(le_u16(&hdr, 28)?);
        let extra_len = u64::from(le_u16(&hdr, 30)?);
        let comment_len = u64::from(le_u16(&hdr, 32)?);
        let lho = u64::from(le_u32(&hdr, 42)?);
        let entry_end = cursor
            .checked_add(46)?
            .checked_add(name_len)?
            .checked_add(extra_len)?
            .checked_add(comment_len)?;
        if entry_end > end {
            return None;
        }
        let name = read_exact_at(reader, cursor + 46, name_len as usize)?;

        // Local header cross-check (bounded by file length `len`).
        if lho >= len || lho.checked_add(30)? > len {
            return None;
        }
        let lhdr = read_exact_at(reader, lho, 30)?;
        if !lhdr.starts_with(b"PK\x03\x04") {
            return None;
        }
        let lname_len = u64::from(le_u16(&lhdr, 26)?);
        let lextra_len = u64::from(le_u16(&lhdr, 28)?);
        if lname_len != name_len {
            return None;
        }
        let data_offset = lho
            .checked_add(30)?
            .checked_add(lname_len)?
            .checked_add(lextra_len)?;
        if data_offset > len {
            return None;
        }
        let lname = read_exact_at(reader, lho + 30, lname_len as usize)?;
        if lname != name {
            return None;
        }

        if index == 0 {
            summary.first = Some(ZipFirstEntry {
                name_is_mimetype: name == b"mimetype",
                method,
                flags,
                comp_size,
                uncomp_size,
                data_offset,
            });
        }
        if name == b"[Content_Types].xml" {
            summary.has_content_types = true;
        } else if name == b"word/document.xml" {
            summary.has_word_document = true;
        } else if name == b"xl/workbook.xml" {
            summary.has_xl_workbook = true;
        } else if name == b"ppt/presentation.xml" {
            summary.has_ppt_presentation = true;
        }
        if name == b"vbaProject.bin" || name.ends_with(b"/vbaProject.bin") {
            summary.has_vba_project = true;
        }
        if name == b"AndroidManifest.xml" {
            summary.has_android_manifest = true;
        }
        if name == b"classes.dex" {
            summary.has_classes_dex = true;
        }
        cursor = entry_end;
    }
    (cursor == end).then_some(summary)
}

fn validate_extension_format<R: Read + Seek>(ext: &str, reader: &mut R, len: u64) -> Option<bool> {
    let lower = ext.to_ascii_lowercase();
    let kind = match lower.as_str() {
        "jpeg" => "jpg",
        "tif" => "tiff",
        other => other,
    };
    if matches!(kind, "txt" | "csv" | "json" | "xml" | "yaml" | "toml") {
        return Some(is_text_body(reader, len));
    }
    if kind == "bin" {
        return Some(len > 0);
    }
    if kind == "svg" {
        let prefix = read_prefix(reader, len.min(MAX_SVG_PREFIX)).ok()?;
        return Some(has_svg_root(&prefix));
    }
    let prefix = read_prefix(reader, len.min(4096)).ok()?;
    let magic_ok = match kind {
        "pdf" => prefix.starts_with(b"%PDF-"),
        "rtf" => prefix.starts_with(b"{\\rtf"),
        "doc" | "xls" | "ppt" => prefix.starts_with(b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1"),
        "gz" | "tgz" | "tar.gz" => prefix.starts_with(b"\x1F\x8B"),
        "bz2" | "tar.bz2" => prefix.starts_with(b"BZh"),
        "xz" | "tar.xz" => prefix.starts_with(b"\xFD7zXZ\x00"),
        "zst" | "tar.zst" => prefix.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]),
        "7z" => prefix.starts_with(b"7z\xBC\xAF\x27\x1C"),
        "rar" => prefix.starts_with(b"Rar!\x1A\x07"),
        "png" => prefix.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpg" => prefix.starts_with(b"\xFF\xD8\xFF"),
        "gif" => prefix.starts_with(b"GIF87a") || prefix.starts_with(b"GIF89a"),
        "webp" => prefix.starts_with(b"RIFF") && prefix.get(8..12) == Some(&b"WEBP"[..]),
        "bmp" => prefix.starts_with(b"BM"),
        "ico" => prefix.starts_with(b"\x00\x00\x01\x00"),
        "tiff" => prefix.starts_with(b"II*\x00") || prefix.starts_with(b"MM\x00*"),
        "mp3" => {
            prefix.starts_with(b"ID3")
                || (prefix.len() >= 2 && prefix[0] == 0xFF && prefix[1] & 0xE0 == 0xE0)
        }
        "wav" => prefix.starts_with(b"RIFF") && prefix.get(8..12) == Some(&b"WAVE"[..]),
        "ogg" => prefix.starts_with(b"OggS"),
        "webm" | "mkv" => prefix.starts_with(b"\x1A\x45\xDF\xA3"),
        "avi" => prefix.starts_with(b"RIFF") && prefix.get(8..11) == Some(&b"AVI"[..]),
        "flac" => prefix.starts_with(b"fLaC"),
        "woff" => prefix.starts_with(b"wOFF"),
        "woff2" => prefix.starts_with(b"wOF2"),
        "ttf" => {
            prefix.starts_with(b"\x00\x01\x00\x00")
                || prefix.starts_with(b"true")
                || prefix.starts_with(b"ttcf")
        }
        "otf" => prefix.starts_with(b"OTTO"),
        _ => false,
    };
    if magic_ok {
        return Some(true);
    }
    match kind {
        "tar" => Some(read_exact_at(reader, 257, 5)? == b"ustar"),
        "zip" => Some(inspect_zip(reader, len).is_some()),
        "docx" => Some(ooxml_valid(reader, len, "word/document", true)),
        "xlsx" => Some(ooxml_valid(reader, len, "xl/workbook", true)),
        "pptx" => Some(ooxml_valid(reader, len, "ppt/presentation", true)),
        "docm" => Some(ooxml_valid(reader, len, "word/document", false)),
        "xlsm" => Some(ooxml_valid(reader, len, "xl/workbook", false)),
        "pptm" => Some(ooxml_valid(reader, len, "ppt/presentation", false)),
        "odt" => Some(odf_valid(
            reader,
            len,
            b"application/vnd.oasis.opendocument.text",
        )),
        "ods" => Some(odf_valid(
            reader,
            len,
            b"application/vnd.oasis.opendocument.spreadsheet",
        )),
        "odp" => Some(odf_valid(
            reader,
            len,
            b"application/vnd.oasis.opendocument.presentation",
        )),
        "epub" => Some(odf_valid(reader, len, b"application/epub+zip")),
        "avif" => Some(bmff_brands_match(reader, len, BmffKind::Avif)),
        "mp4" => Some(bmff_brands_match(reader, len, BmffKind::Mp4)),
        "m4a" => Some(bmff_brands_match(reader, len, BmffKind::M4a)),
        "mov" => Some(bmff_brands_match(reader, len, BmffKind::Mov)),
        _ => Some(false),
    }
}

fn ooxml_valid<R: Read + Seek>(
    reader: &mut R,
    len: u64,
    main_part_prefix: &str,
    forbid_vba: bool,
) -> bool {
    let Some(zip) = inspect_zip(reader, len) else {
        return false;
    };
    let main_present = match main_part_prefix {
        "word/document" => zip.has_word_document,
        "xl/workbook" => zip.has_xl_workbook,
        "ppt/presentation" => zip.has_ppt_presentation,
        _ => false,
    };
    zip.has_content_types && main_present && !(forbid_vba && zip.has_vba_project)
}

fn odf_valid<R: Read + Seek>(reader: &mut R, len: u64, expected: &[u8]) -> bool {
    let Some(zip) = inspect_zip(reader, len) else {
        return false;
    };
    let Some(first) = zip.first else {
        return false;
    };
    if !first.name_is_mimetype
        || first.method != 0
        || first.flags & 1 != 0
        || first.comp_size == 0
        || first.comp_size > 128
        || first.uncomp_size != first.comp_size
    {
        return false;
    }
    if first
        .data_offset
        .checked_add(first.comp_size)
        .is_none_or(|end| end > len)
    {
        return false;
    }
    read_exact_at(reader, first.data_offset, first.comp_size as usize)
        .is_some_and(|data| data == expected)
}

fn is_text_body<R: Read + Seek>(reader: &mut R, len: u64) -> bool {
    if reader.seek(SeekFrom::Start(0)).is_err() || len == 0 {
        return false;
    }
    let mut remaining = len;
    let mut buf = [0u8; 65_536];
    while remaining > 0 {
        let want = remaining.min(buf.len() as u64) as usize;
        match reader.read(&mut buf[..want]) {
            Ok(0) | Err(_) => return false,
            Ok(n) => {
                if buf[..n].iter().any(|b| is_forbidden_text_byte(*b)) {
                    return false;
                }
                remaining -= n as u64;
            }
        }
    }
    true
}

fn is_forbidden_text_byte(b: u8) -> bool {
    b <= 0x08 || b == 0x0B || (0x0E..=0x1F).contains(&b) || b == 0x7F
}

#[derive(Clone, Copy)]
enum BmffKind {
    Avif,
    Mp4,
    M4a,
    Mov,
}

fn bmff_brands_match<R: Read + Seek>(reader: &mut R, len: u64, kind: BmffKind) -> bool {
    let Some(header) = read_exact_at(reader, 0, 16) else {
        return false;
    };
    if &header[4..8] != b"ftyp" {
        return false;
    }
    let size32 = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
    if size32 == 1 {
        let Some(ext_header) = read_exact_at(reader, 0, 24) else {
            return false;
        };
        let large = u64::from_be_bytes([
            ext_header[8],
            ext_header[9],
            ext_header[10],
            ext_header[11],
            ext_header[12],
            ext_header[13],
            ext_header[14],
            ext_header[15],
        ]);
        if large < 24 || large > len {
            return false;
        }
        let major: &[u8] = &ext_header[16..20];
        let compat_end = large.min(4096);
        let compat = read_exact_at(reader, 24, (compat_end - 24) as usize).unwrap_or_default();
        bmff_brands_accepted(kind, major, &compat)
    } else {
        if size32 < 16 || u64::from(size32) > len {
            return false;
        }
        let major: &[u8] = &header[8..12];
        let compat_end = u64::from(size32).min(4096);
        let compat = read_exact_at(reader, 16, (compat_end - 16) as usize).unwrap_or_default();
        bmff_brands_accepted(kind, major, &compat)
    }
}

fn bmff_brands_accepted(kind: BmffKind, major: &[u8], compat: &[u8]) -> bool {
    std::iter::once(major)
        .chain(compat.as_chunks::<4>().0.iter().map(|c: &[u8; 4]| &c[..]))
        .any(|brand| bmff_brand_accepted(kind, brand))
}

fn bmff_brand_accepted(kind: BmffKind, brand: &[u8]) -> bool {
    match kind {
        BmffKind::Avif => brand == b"avif" || brand == b"avis",
        BmffKind::Mp4 => {
            matches!(
                brand,
                b"isom" | b"mp41" | b"mp42" | b"mp4v" | b"avc1" | b"3gp4" | b"3gp5"
            ) || (brand.len() == 4 && brand.starts_with(b"iso") && brand[3].is_ascii_digit())
        }
        BmffKind::M4a => brand == b"M4A " || brand == b"M4P " || brand == b"isom",
        BmffKind::Mov => brand == b"qt  " || brand == b"mqt ",
    }
}

fn percent_decode(raw: &str) -> Vec<u8> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn validate(ext: &str, bytes: &[u8]) -> Result<(), FileValidationError> {
        let mut cursor = Cursor::new(bytes.to_vec());
        let len = bytes.len() as u64;
        validate_file_reader(ext, "/files/item", None, &mut cursor, len)
    }

    // ---- Pure-Rust stored ZIP builder (test-only) ----

    struct ZipEntrySpec<'a> {
        name: &'a str,
        method: u16,
        flags: u16,
        data: &'a [u8],
    }

    fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        build_zip(
            &entries
                .iter()
                .map(|(name, data)| ZipEntrySpec {
                    name,
                    method: 0,
                    flags: 0,
                    data,
                })
                .collect::<Vec<_>>(),
        )
    }

    fn build_zip(specs: &[ZipEntrySpec<'_>]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for spec in specs {
            let lho = out.len() as u32;
            let name = spec.name.as_bytes();
            out.extend_from_slice(&0x04034b50u32.to_le_bytes()); // local sig
            out.extend_from_slice(&20u16.to_le_bytes()); // version
            out.extend_from_slice(&spec.flags.to_le_bytes());
            out.extend_from_slice(&spec.method.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes()); // time/date
            out.extend_from_slice(&0u32.to_le_bytes()); // crc
            out.extend_from_slice(&(spec.data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(spec.data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra len
            out.extend_from_slice(name);
            out.extend_from_slice(spec.data);

            cd.extend_from_slice(&0x02014b50u32.to_le_bytes()); // CD sig
            cd.extend_from_slice(&20u16.to_le_bytes()); // version made
            cd.extend_from_slice(&20u16.to_le_bytes()); // version needed
            cd.extend_from_slice(&spec.flags.to_le_bytes());
            cd.extend_from_slice(&spec.method.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes()); // time/date
            cd.extend_from_slice(&0u32.to_le_bytes()); // crc
            cd.extend_from_slice(&(spec.data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(spec.data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes()); // extra
            cd.extend_from_slice(&0u16.to_le_bytes()); // comment
            cd.extend_from_slice(&0u16.to_le_bytes()); // disk
            cd.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
            cd.extend_from_slice(&0u32.to_le_bytes()); // external attrs
            cd.extend_from_slice(&lho.to_le_bytes());
            cd.extend_from_slice(name);
        }
        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);
        out.extend_from_slice(&0x06054b50u32.to_le_bytes()); // EOCD sig
        out.extend_from_slice(&0u16.to_le_bytes()); // disk
        out.extend_from_slice(&0u16.to_le_bytes()); // cd disk
        out.extend_from_slice(&(specs.len() as u16).to_le_bytes());
        out.extend_from_slice(&(specs.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // comment len
        out
    }

    fn ooxml(main_part: &str, extra: &[(&str, &[u8])]) -> Vec<u8> {
        let mut entries = vec![
            ("[Content_Types].xml", b"<Types/>".as_slice()),
            (main_part, b"main".as_slice()),
        ];
        entries.extend_from_slice(extra);
        stored_zip(&entries)
    }

    fn eocd_pos(bytes: &[u8]) -> usize {
        bytes
            .windows(4)
            .rposition(|w| w == b"PK\x05\x06")
            .expect("EOCD present")
    }

    fn ftyp(extended: bool, major: &[u8; 4], compat: &[[u8; 4]]) -> Vec<u8> {
        let mut payload = Vec::new();
        if extended {
            payload.extend_from_slice(major);
            payload.extend_from_slice(&0u32.to_be_bytes()); // minor version
            for c in compat {
                payload.extend_from_slice(c);
            }
            let size = (16 + payload.len()) as u64;
            let mut out = Vec::new();
            out.extend_from_slice(&1u32.to_be_bytes());
            out.extend_from_slice(b"ftyp");
            out.extend_from_slice(&size.to_be_bytes());
            out.extend_from_slice(&payload);
            return out;
        }
        payload.extend_from_slice(major);
        payload.extend_from_slice(&0u32.to_be_bytes()); // minor version
        for c in compat {
            payload.extend_from_slice(c);
        }
        let size = (8 + payload.len()) as u32;
        let mut out = Vec::new();
        out.extend_from_slice(&size.to_be_bytes());
        out.extend_from_slice(b"ftyp");
        out.extend_from_slice(&payload);
        out
    }

    fn pe_bytes() -> Vec<u8> {
        let mut b = vec![0u8; 0x84];
        b[0] = b'M';
        b[1] = b'Z';
        b[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        b[0x80..0x84].copy_from_slice(b"PE\0\0");
        b
    }

    fn deb_bytes(member: &[u8; 16]) -> Vec<u8> {
        let mut b = b"!<arch>\n".to_vec();
        b.extend_from_slice(member);
        b.extend_from_slice(&[0u8; 44]); // rest of 60-byte ar header
        b
    }

    #[test]
    fn bucket_and_exclusion_tables_are_exact_and_disjoint() {
        let docs = ["pdf", "csv", "epub", "txt"];
        let risky = [
            "doc", "docx", "docm", "xls", "xlsx", "xlsm", "ppt", "pptx", "pptm", "odt", "ods",
            "odp", "rtf",
        ];
        let attach = [
            "zip", "tar", "gz", "tgz", "bz2", "xz", "7z", "rar", "zst", "tar.gz", "tar.bz2",
            "tar.xz", "tar.zst", "png", "jpg", "jpeg", "gif", "webp", "svg", "avif", "bmp", "ico",
            "tif", "tiff", "mp3", "mp4", "m4a", "wav", "ogg", "webm", "mov", "avi", "mkv", "flac",
            "woff", "woff2", "ttf", "otf",
        ];
        let excluded = [
            "dmg", "exe", "msi", "pkg", "appx", "msix", "deb", "rpm", "apk", "appimage", "snap",
            "flatpak", "iso", "bat", "cmd", "com", "scr", "ps1", "psm1", "sh", "bash", "zsh",
            "run", "vbs", "jar", "ipa", "dll", "so", "dylib",
        ];
        for ext in docs {
            assert_eq!(
                bucket_for_extension(ext),
                Some(FileBucket::Documents),
                "{ext}"
            );
        }
        for ext in risky {
            assert_eq!(
                bucket_for_extension(ext),
                Some(FileBucket::RiskyDocuments),
                "{ext}"
            );
        }
        for ext in attach {
            assert_eq!(
                bucket_for_extension(ext),
                Some(FileBucket::Attachments),
                "{ext}"
            );
        }
        for ext in excluded {
            assert_eq!(bucket_for_extension(ext), None, "{ext}");
            assert!(is_excluded_extension(ext), "{ext}");
            assert!(is_non_page_extension(ext), "{ext}");
        }
        for ext in ["pdf", "docx", "zip", "png", "csv", "txt"] {
            assert!(!is_excluded_extension(ext), "{ext}");
            assert!(is_non_page_extension(ext), "{ext}");
        }
        for ext in [
            "html", "htm", "md", "php", "json", "xml", "yaml", "toml", "bin",
        ] {
            assert_eq!(bucket_for_extension(ext), None, "{ext}");
            assert!(!is_excluded_extension(ext), "{ext}");
            assert!(!is_non_page_extension(ext), "{ext}");
        }
    }

    #[test]
    fn path_extension_decodes_compounds_dotfiles_and_trailing_dots() {
        let cases = [
            ("/a/b/doc.PDF", Some("pdf")),
            ("/archive.tar.gz", Some("tar.gz")),
            ("/archive.TAR.BZ2", Some("tar.bz2")),
            ("/a.tar.xz", Some("tar.xz")),
            ("/a.TAR.ZST", Some("tar.zst")),
            ("/a.tgz", Some("tgz")),
            ("/.pdf", Some("pdf")),
            ("/.tar.gz", Some("tar.gz")),
            ("/file.", None),
            ("/dir.ext/", None),
            ("/", None),
            ("", None),
            ("/setup%2Eexe", Some("exe")),
            ("/a%2Fb.pdf", Some("pdf")),
            ("/noext", None),
            ("/a.b/file", None),
            ("/setup.EXE", Some("exe")),
            ("/notes.tar", Some("tar")),
        ];
        for (path, expected) in cases {
            assert_eq!(path_extension(path).as_deref(), expected, "path {path}");
        }
    }

    #[test]
    fn raw_extension_choice_and_safety_vectors() {
        let cases = [
            ("/paper.pdf", None, "pdf"),
            ("/view.php", Some("application/pdf; charset=binary"), "pdf"),
            (
                "/archive.tar.gz",
                Some("application/octet-stream"),
                "tar.gz",
            ),
            ("/dl", Some("application/pdf"), "pdf"),
            ("/dl", Some("application/json"), "json"),
            ("/dl", Some("application/xml"), "xml"),
            ("/dl", Some("text/xml"), "xml"),
            ("/dl", Some("application/yaml"), "yaml"),
            ("/dl", Some("text/yaml"), "yaml"),
            ("/dl", Some("application/toml"), "toml"),
            ("/dl", Some("text/plain; charset=utf-8"), "txt"),
            ("/dl", Some("IMAGE/JPEG"), "jpg"),
            ("/dl", Some("image/svg+xml"), "svg"),
            ("/dl", Some("application/zip"), "zip"),
            ("/dl", Some("audio/mpeg"), "mp3"),
            ("/dl", None, "bin"),
            ("/unknown.xyz", Some("application/x-weird"), "bin"),
            ("/setup.exe", Some("application/pdf"), "pdf"),
            ("/setup.exe", None, "bin"),
        ];
        for (path, ct, expected) in cases {
            assert_eq!(raw_extension_for_seed(path, ct), expected, "{path} {ct:?}");
        }
        for ok in ["pdf", "tar.gz", "json", "a1.b2", "bin", "svg"] {
            assert!(is_safe_raw_extension(ok), "{ok}");
        }
        for bad in [
            "", "html", "htm", "xhtml", "md", ".pdf", "pdf.", "a..b", "a/b", "a\\b", "a b", "PDF",
            "a-1",
        ] {
            assert!(!is_safe_raw_extension(bad), "{bad}");
        }
        assert!(is_safe_raw_extension(&"a".repeat(32)));
        assert!(!is_safe_raw_extension(&"a".repeat(33)));
    }

    #[test]
    fn document_and_archive_magic_accept_and_reject() {
        assert!(validate("pdf", b"%PDF-1.7\n...").is_ok());
        assert!(validate("pdf", b"PDF-1.7").is_err());
        assert!(validate("rtf", b"{\\rtf1\\ansi hello}").is_ok());
        assert!(validate("rtf", b"{\\doc}").is_err());
        let ole = b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1rest";
        for ext in ["doc", "xls", "ppt"] {
            assert!(validate(ext, ole).is_ok(), "{ext}");
            assert!(validate(ext, b"PK\x03\x04fake").is_err(), "{ext}");
        }

        assert!(validate("zip", &stored_zip(&[])).is_ok(), "empty EOCD ZIP");
        assert!(validate("gz", &[0x1F, 0x8B, 0x08, 0]).is_ok());
        assert!(validate("tgz", &[0x1F, 0x8B]).is_ok());
        assert!(validate("tar.gz", &[0x1F, 0x8B, 0x00]).is_ok());
        assert!(validate("gz", &[0x1F, 0x9B]).is_err());
        assert!(validate("bz2", b"BZh91AY").is_ok());
        assert!(validate("tar.bz2", b"BZh").is_ok());
        assert!(validate("bz2", b"BZ0").is_err());
        assert!(validate("xz", b"\xFD7zXZ\x00more").is_ok());
        assert!(validate("tar.xz", b"\xFD7zXZ\x00").is_ok());
        assert!(validate("xz", b"7zXZ\x00").is_err());
        assert!(validate("zst", &[0x28, 0xB5, 0x2F, 0xFD]).is_ok());
        assert!(validate("tar.zst", &[0x28, 0xB5, 0x2F, 0xFD]).is_ok());
        assert!(validate("zst", &[0x28, 0xB5, 0x00]).is_err());
        assert!(validate("7z", b"7z\xBC\xAF\x27\x1C").is_ok());
        assert!(validate("7z", b"7z\xBC\xAF\x27").is_err());
        assert!(validate("rar", b"Rar!\x1A\x07\x00").is_ok());
        assert!(validate("rar", b"Rar!\x1A\x06").is_err());
        let mut tar = vec![b'0'; 512];
        tar[257..262].copy_from_slice(b"ustar");
        assert!(validate("tar", &tar).is_ok());
        let mut bad_tar = tar.clone();
        bad_tar[257] = b'X';
        assert!(validate("tar", &bad_tar).is_err());
        assert!(validate("tar", b"ustar").is_err());
    }

    #[test]
    fn zip_structure_corruption_is_rejected() {
        let zip = stored_zip(&[("a.txt", b"hello world"), ("b.bin", &[0x00, 0xFF])]);
        assert!(validate("zip", &zip).is_ok());

        // EOCD signature broken.
        let mut bad_eocd = zip.clone();
        let e = eocd_pos(&bad_eocd);
        bad_eocd[e] = 0;
        assert_eq!(
            validate("zip", &bad_eocd),
            Err(FileValidationError::TypeMismatch)
        );

        // EOCD CD offset past EOF.
        let mut bad_off = zip.clone();
        bad_off[e + 16..e + 20].copy_from_slice(&(zip.len() as u32 + 100).to_le_bytes());
        assert!(validate("zip", &bad_off).is_err());

        // EOCD CD size past EOF.
        let mut bad_size = zip.clone();
        bad_size[e + 12..e + 16].copy_from_slice(&0x00FF_FFFFu32.to_le_bytes());
        assert!(validate("zip", &bad_size).is_err());

        // EOCD CD size > 16 MiB cap.
        let mut huge_cd = zip.clone();
        huge_cd[e + 12..e + 16].copy_from_slice(&(16 * 1024 * 1024u32 + 1).to_le_bytes());
        assert!(validate("zip", &huge_cd).is_err());

        // Entry count under and over reported count.
        for wrong_count in [1u16, 3u16, 0xFFFFu16] {
            let mut bad_count = zip.clone();
            bad_count[e + 10..e + 12].copy_from_slice(&wrong_count.to_le_bytes());
            bad_count[e + 8..e + 10].copy_from_slice(&wrong_count.to_le_bytes());
            assert!(validate("zip", &bad_count).is_err(), "count {wrong_count}");
        }

        // Multi-disk flags.
        let mut multi = zip.clone();
        multi[e + 4..e + 6].copy_from_slice(&1u16.to_le_bytes());
        assert!(validate("zip", &multi).is_err());

        // Local header offset outside file.
        let mut bad_lho = zip.clone();
        let cd_off = u32::from_le_bytes(zip[e + 16..e + 20].try_into().unwrap()) as usize;
        bad_lho[cd_off + 42..cd_off + 46].copy_from_slice(&0xFFFFF000u32.to_le_bytes());
        assert!(validate("zip", &bad_lho).is_err());

        // Local header signature not PK\x03\x04.
        let mut bad_lsig = zip.clone();
        bad_lsig[0] = b'X';
        assert!(validate("zip", &bad_lsig).is_err());

        // Local header name differs from central directory name.
        let mut diff_name = zip.clone();
        diff_name[30] = b'z';
        assert!(validate("zip", &diff_name).is_err());

        // Local header filename length mismatch.
        let mut diff_len = zip.clone();
        diff_len[26..28].copy_from_slice(&99u16.to_le_bytes());
        assert!(validate("zip", &diff_len).is_err());

        // Non-CD signature where first CD entry should be.
        let mut bad_cdsig = zip.clone();
        bad_cdsig[cd_off] = 0;
        assert!(validate("zip", &bad_cdsig).is_err());
    }

    #[test]
    fn ooxml_macro_parts_and_main_parts_are_enforced() {
        assert!(validate("docx", &ooxml("word/document.xml", &[])).is_ok());
        assert!(validate("xlsx", &ooxml("xl/workbook.xml", &[])).is_ok());
        assert!(validate("pptx", &ooxml("ppt/presentation.xml", &[])).is_ok());
        assert!(validate("docx", &stored_zip(&[("word/document.xml", b"m")])).is_err());
        assert!(validate("docx", &ooxml("xl/workbook.xml", &[])).is_err());

        for (ext, main, vba) in [
            ("docx", "word/document.xml", "word/vbaProject.bin"),
            ("xlsx", "xl/workbook.xml", "xl/vbaProject.bin"),
            ("pptx", "ppt/presentation.xml", "ppt/vbaProject.bin"),
        ] {
            let with_vba = ooxml(main, &[(vba, b"macro")]);
            assert_eq!(
                validate(ext, &with_vba),
                Err(FileValidationError::TypeMismatch),
                "{ext} with macro"
            );
        }

        for (ext, main, vba) in [
            ("docm", "word/document.xml", "word/vbaProject.bin"),
            ("xlsm", "xl/workbook.xml", "xl/vbaProject.bin"),
            ("pptm", "ppt/presentation.xml", "ppt/vbaProject.bin"),
        ] {
            assert!(
                validate(ext, &ooxml(main, &[(vba, b"macro")])).is_ok(),
                "{ext}"
            );
            assert!(validate(ext, &ooxml(main, &[])).is_ok(), "{ext} no vba");
            assert!(
                validate(ext, &stored_zip(&[(main, b"m")])).is_err(),
                "{ext} no ct"
            );
        }
    }

    #[test]
    fn odf_and_epub_require_first_stored_unencrypted_mimetype() {
        for (ext, mime) in [
            ("odt", "application/vnd.oasis.opendocument.text"),
            ("ods", "application/vnd.oasis.opendocument.spreadsheet"),
            ("odp", "application/vnd.oasis.opendocument.presentation"),
            ("epub", "application/epub+zip"),
        ] {
            let good = stored_zip(&[("mimetype", mime.as_bytes()), ("content.xml", b"body")]);
            assert!(validate(ext, &good).is_ok(), "{ext} good");

            // Non-first mimetype.
            let second = stored_zip(&[("content.xml", b"body"), ("mimetype", mime.as_bytes())]);
            assert!(validate(ext, &second).is_err(), "{ext} second");

            // Missing mimetype.
            let missing = stored_zip(&[("content.xml", b"body")]);
            assert!(validate(ext, &missing).is_err(), "{ext} missing");

            // Wrong mimetype content.
            let wrong = stored_zip(&[("mimetype", b"application/wrong"), ("x", b"y")]);
            assert!(validate(ext, &wrong).is_err(), "{ext} wrong mime");

            // Method 8 (deflate) mimetype.
            let deflated = build_zip(&[
                ZipEntrySpec {
                    name: "mimetype",
                    method: 8,
                    flags: 0,
                    data: mime.as_bytes(),
                },
                ZipEntrySpec {
                    name: "x",
                    method: 0,
                    flags: 0,
                    data: b"y",
                },
            ]);
            assert!(validate(ext, &deflated).is_err(), "{ext} method 8");

            // Oversized mimetype (> 128 bytes) fails.
            let oversized_mime = stored_zip(&[("mimetype", &[b'a'; 129])]);
            assert!(
                validate(ext, &oversized_mime).is_err(),
                "{ext} oversized mimetype"
            );

            // Encrypted flag on mimetype.
            let encrypted = build_zip(&[ZipEntrySpec {
                name: "mimetype",
                method: 0,
                flags: 1,
                data: mime.as_bytes(),
            }]);
            assert!(validate(ext, &encrypted).is_err(), "{ext} encrypted");
        }
        assert!(
            validate(
                "epub",
                &stored_zip(&[("mimetype", b"application/epub+zip")])
            )
            .is_ok()
        );
        assert!(validate("odt", &stored_zip(&[("mimetype", b"application/epub+zip")])).is_err());
    }

    #[test]
    fn image_magic_and_iso_bmff_brands() {
        assert!(validate_image_magic("png", b"\x89PNG\r\n\x1a\n123"));
        assert!(!validate_image_magic("png", b"\x89PNG\r\n\x1a"));
        assert!(validate_image_magic("jpg", &[0xFF, 0xD8, 0xFF, 0xE0]));
        assert!(validate_image_magic("jpeg", &[0xFF, 0xD8, 0xFF]));
        assert!(!validate_image_magic("jpg", &[0xFF, 0xD8, 0xFE]));
        assert!(validate_image_magic("gif", b"GIF87a..."));
        assert!(validate_image_magic("gif", b"GIF89a..."));
        assert!(!validate_image_magic("gif", b"GIF00a"));
        assert!(validate_image_magic(
            "webp",
            b"RIFF\x04\x00\x00\x00WEBPVP8 "
        ));
        assert!(!validate_image_magic("webp", b"RIFF\x04\x00\x00\x00WAVE"));
        assert!(validate_image_magic("bmp", b"BMxxxx"));
        assert!(validate_image_magic("ico", &[0, 0, 1, 0, 1, 0]));
        assert!(validate_image_magic("tif", b"II*\0\x08\x00"));
        assert!(validate_image_magic("tiff", b"MM\0*\x00\x08"));
        assert!(!validate_image_magic("tiff", b"II+\0"));
        assert!(validate_image_magic("avif", &ftyp(false, b"avif", &[])));
        assert!(validate_image_magic(
            "avif",
            &ftyp(true, b"mif1", &[*b"avis"])
        ));
        assert!(!validate_image_magic(
            "avif",
            &ftyp(false, b"mp41", &[*b"isom"])
        ));

        // Cross-brand matrix: intersection of {major} union compatible with accepted set.
        assert!(validate("mp4", &ftyp(false, b"mp41", &[])).is_ok());
        assert!(validate("mp4", &ftyp(false, b"iso4", &[])).is_ok());
        assert!(validate("mp4", &ftyp(false, b"isox", &[])).is_err());
        for brand in [*b"mp42", *b"mp4v", *b"avc1", *b"3gp4", *b"3gp5", *b"isom"] {
            assert!(
                validate("mp4", &ftyp(true, &brand, &[])).is_ok(),
                "{brand:?}"
            );
        }
        assert!(validate("mp4", &ftyp(false, b"M4A ", &[*b"isom"])).is_ok());
        assert!(validate("m4a", &ftyp(false, b"M4A ", &[])).is_ok());
        assert!(validate("m4a", &ftyp(false, b"M4P ", &[])).is_ok());
        assert!(validate("m4a", &ftyp(false, b"mp41", &[*b"isom"])).is_ok());
        assert!(validate("m4a", &ftyp(false, b"mp41", &[])).is_err());
        assert!(validate("mov", &ftyp(false, b"qt  ", &[])).is_ok());
        assert!(validate("mov", &ftyp(false, b"mqt ", &[])).is_ok());
        assert!(validate("mov", &ftyp(false, b"isom", &[*b"qt  "])).is_ok());
        assert!(validate("mov", &ftyp(false, b"isom", &[])).is_err());

        // Linked file names keep `jpeg` and `tif` extensions.
        assert!(validate("jpeg", &[0xFF, 0xD8, 0xFF]).is_ok());
        assert!(validate("tif", b"II*\0").is_ok());
    }

    #[test]
    fn image_magic_enforces_html_and_executable_guards() {
        // PNG magic plus ISO9660 `CD001` at offset 32769 passes the extension
        // format check but must be rejected by the executable magic guard.
        let mut png_iso = vec![0u8; 32780];
        png_iso[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png_iso[32769..32774].copy_from_slice(b"CD001");
        assert!(
            validate_extension_format("png", &mut Cursor::new(&png_iso), png_iso.len() as u64)
                .unwrap_or(false),
            "fixture passes PNG extension format alone"
        );
        assert!(!validate_image_magic("png", &png_iso));

        // Leading HTML markup is rejected even where the extension rule alone accepts bytes.
        assert!(!validate_image_magic(
            "bin",
            b"<!DOCTYPE html><html></html>"
        ));
        assert!(!validate_image_magic("bin", b"  <body>hi</body>"));
        assert!(!validate_image_magic("bin", b"\xEF\xBB\xBF<html>"));
        assert!(validate_image_magic("bin", b"not html"));
    }

    #[test]
    fn media_audio_video_and_font_magic() {
        assert!(validate("mp3", b"ID3\x04\x00").is_ok());
        assert!(validate("mp3", &[0xFF, 0xFB, 0x90, 0x00]).is_ok());
        assert!(validate("mp3", &[0xFF, 0x00, 0x90]).is_err());
        assert!(validate("wav", b"RIFF\x00\x00\x00\x00WAVEfmt ").is_ok());
        assert!(validate("ogg", b"OggS\x00").is_ok());
        assert!(validate("webm", b"\x1A\x45\xDF\xA3\x9F").is_ok());
        assert!(validate("mkv", b"\x1A\x45\xDF\xA3").is_ok());
        assert!(validate("avi", b"RIFF\x00\x00\x00\x00AVI LIST").is_ok());
        assert!(validate("flac", b"fLaC\x00\x00").is_ok());
        assert!(validate("woff", b"wOFF\x00\x01").is_ok());
        assert!(validate("woff2", b"wOF2\x00\x00").is_ok());
        assert!(validate("ttf", b"\x00\x01\x00\x00").is_ok());
        assert!(validate("ttf", b"true").is_ok());
        assert!(validate("ttf", b"ttcf").is_ok());
        assert!(validate("ttf", b"OTTO").is_err());
        assert!(validate("otf", b"OTTO\x00").is_ok());
        assert!(validate("mp4", b"not-a-box").is_err());
    }

    #[test]
    fn text_and_bin_rules() {
        assert!(validate("txt", b"Printable text mentioning %PDF- inside\n").is_ok());
        assert!(validate("csv", b"a,b\r\n1,2\n").is_ok());
        for bad in [0x00u8, 0x01, 0x08, 0x0B, 0x0E, 0x1F, 0x7F] {
            let data = vec![b'a', b'b', bad, b'c'];
            assert_eq!(
                validate("txt", &data),
                Err(FileValidationError::TypeMismatch),
                "byte {bad:#x}"
            );
            assert!(validate("csv", &data).is_err(), "csv {bad:#x}");
        }
        assert!(validate("txt", b"\t\n\r\x0Cutf8:\xC3\xA9\xE6\x97\xA5 raw:\xFF").is_ok());
        for ext in ["json", "xml", "yaml", "toml"] {
            assert!(validate(ext, b"{\"a\":1}\n").is_ok(), "{ext}");
            assert!(validate(ext, b"a\x00b").is_err(), "{ext} nul");
        }
        assert!(validate("txt", b"").is_err());
        assert!(validate("bin", b"\x00\x01\x02arbitrary\xFFbinary").is_ok());
    }

    #[test]
    fn svg_root_rules() {
        for good in [
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>".as_slice(),
            b"<svg/>",
            b"<svg >",
            b"\xEF\xBB\xBF  \n<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!-- hi -->\n<svg>",
            b"<?xml version=\"1.0\"?><!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \"http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd\"><svg>",
            b"<!DOCTYPE svg [ <!ENTITY gt \"a>b\"> ]>\n<!-- c -->\n<svg/>",
        ] {
            assert!(has_svg_root(good), "expected svg root: {:?}", String::from_utf8_lossy(good));
            assert!(validate("svg", good).is_ok());
        }
        for bad in [
            b"".as_slice(),
            b"hello",
            b"<html><body></body></html>",
            b"<svgfoo>",
            b"<svg",
            b"%PDF-1.7",
            b"\x7FELF\x00",
            b"<?xml version=\"1.0\"",
            b"<!-- unclosed",
            b"<!DOCTYPE svg [ <!ENTITY x \"unclosed\"> <svg>",
            b"<!DOCTYPE svg><!DOCTYPE svg><svg/>",
            b"<!DOCTYPE html><svg>",
        ] {
            assert!(!has_svg_root(bad), "unexpected svg root: {bad:?}");
            assert!(validate("svg", bad).is_err());
        }
    }

    #[test]
    fn html_byte_guard_delimiters_and_comments() {
        for html in [
            b"<!DOCTYPE html><html>".as_slice(),
            b"  \r\n\t<!doctype html >",
            b"\xEF\xBB\xBF<html lang=\"en\">",
            b"<html>",
            b"<html/>",
            b"<body class=\"x\">",
            b"\x0C<body>",
        ] {
            assert!(has_html_signature(html), "expected html: {html:?}");
        }
        for not_html in [
            b"<!-- <!DOCTYPE html> -->".as_slice(),
            b"<htmlish>",
            b"<bodyguard",
            b"%PDF-1.7\n<html>",
            b"plain text",
            b"<html",
        ] {
            assert!(
                !has_html_signature(not_html),
                "unexpected html: {not_html:?}"
            );
        }
        // HTML byte guard runs before extension magic so callers map HtmlContent.
        assert_eq!(
            validate("pdf", b"<html><body>not a pdf</body></html>"),
            Err(FileValidationError::HtmlContent)
        );
        assert_eq!(
            validate("bin", b"  <!DOCTYPE html>"),
            Err(FileValidationError::HtmlContent)
        );
        // Empty body is TypeMismatch before HTML guard.
        assert_eq!(validate("pdf", b""), Err(FileValidationError::TypeMismatch));
    }

    #[test]
    fn executable_guards_and_pe_ar_deb_boundaries() {
        for essence in [
            "application/x-msdownload",
            "application/x-dosexec",
            "application/vnd.microsoft.portable-executable",
            "application/x-executable",
            "application/x-elf",
            "application/x-mach-binary",
            "application/x-msi",
            "application/x-apple-diskimage",
            "application/vnd.debian.binary-package",
            "application/x-deb",
            "application/x-rpm",
            "application/x-redhat-package-manager",
            "application/vnd.android.package-archive",
            "application/java-archive",
            "application/x-java-archive",
            "application/x-sh",
            "application/x-shellscript",
            "text/x-shellscript",
            "application/x-bat",
            "application/x-iso9660-image",
            "application/x-squashfs",
        ] {
            assert!(is_executable_content_type(essence), "{essence}");
            let mut cursor = Cursor::new(b"%PDF-1.7\nbody".to_vec());
            assert_eq!(
                validate_file_reader(
                    "pdf",
                    "/ok.pdf",
                    Some(&format!("{essence}; charset=binary")),
                    &mut cursor,
                    13,
                ),
                Err(FileValidationError::ExecutableContent),
                "{essence}"
            );
        }
        for ok in [
            "application/octet-stream",
            "application/x-ole-storage",
            "application/pdf",
        ] {
            assert!(!is_executable_content_type(ok), "{ok}");
        }

        // Executable magics on bin and pdf.
        let mut elf = b"\x7FELF".to_vec();
        elf.extend_from_slice(&[0u8; 32]);
        assert_eq!(
            validate("bin", &elf),
            Err(FileValidationError::ExecutableContent)
        );
        assert_eq!(
            validate("bin", &pe_bytes()),
            Err(FileValidationError::ExecutableContent)
        );
        for magic in [
            &b"\xFE\xED\xFA\xCE"[..],
            b"\xCE\xFA\xED\xFE",
            b"\xFE\xED\xFA\xCF",
            b"\xCF\xFA\xED\xFE",
            b"\xCA\xFE\xBA\xBE",
        ] {
            assert_eq!(
                validate("bin", magic),
                Err(FileValidationError::ExecutableContent),
                "{magic:?}"
            );
        }
        assert_eq!(
            validate("bin", b"\xED\xAB\xEE\xDBrest"),
            Err(FileValidationError::ExecutableContent)
        );
        assert_eq!(
            validate("bin", b"hsqs123"),
            Err(FileValidationError::ExecutableContent)
        );
        assert_eq!(
            validate("bin", b"sqsh123"),
            Err(FileValidationError::ExecutableContent)
        );
        let mut iso = vec![0u8; 32780];
        iso[32769..32774].copy_from_slice(b"CD001");
        assert_eq!(
            validate("bin", &iso),
            Err(FileValidationError::ExecutableContent)
        );

        // Bare MZ without valid PE signature at e_lfanew is not PE magic.
        assert!(validate("bin", b"MZ hello plain text").is_ok());
        let mut bad_pe = pe_bytes();
        bad_pe[0x80] = b'X';
        assert!(
            validate("bin", &bad_pe).is_ok(),
            "corrupt PE sig not PE magic"
        );
        let mut huge_pe = pe_bytes();
        huge_pe[0x3c..0x40].copy_from_slice(&0x200000u32.to_le_bytes());
        assert!(
            validate("bin", &huge_pe).is_ok(),
            "e_lfanew >= 1 MiB rejected"
        );

        // deb ar member vs plain ar member.
        assert_eq!(
            validate("bin", &deb_bytes(b"debian-binary   ")),
            Err(FileValidationError::ExecutableContent)
        );
        assert!(validate("bin", &deb_bytes(b"libfoo.o        ")).is_ok());

        // Android package markers only on bin, never on plain .zip, and MANIFEST.MF alone ok.
        let apk = stored_zip(&[
            ("AndroidManifest.xml", b"<manifest/>"),
            ("classes.dex", b"dex"),
        ]);
        assert_eq!(
            validate("bin", &apk),
            Err(FileValidationError::ExecutableContent)
        );
        assert!(validate("zip", &apk).is_ok());
        let dex_only = stored_zip(&[("classes.dex", b"dex")]);
        assert_eq!(
            validate("bin", &dex_only),
            Err(FileValidationError::ExecutableContent)
        );
        let jar_like = stored_zip(&[("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0")]);
        assert!(validate("bin", &jar_like).is_ok());
        assert!(validate("zip", &jar_like).is_ok());

        // Executable guard runs on valid PDF magic with executable MIME.
        let mut cursor = Cursor::new(b"%PDF-1.7\nbody".to_vec());
        assert_eq!(
            validate_file_reader(
                "pdf",
                "/ok.pdf",
                Some("application/x-msdownload"),
                &mut cursor,
                13,
            ),
            Err(FileValidationError::ExecutableContent)
        );

        // Excluded final URL extension after redirects, percent-decoded and case-insensitive.
        for path in [
            "/run.bat",
            "/evil.exe",
            "/SETUP.EXE",
            "/x/setup%2Eexe",
            "/a.ps1",
        ] {
            let mut cursor = Cursor::new(b"%PDF-1.7\nbody".to_vec());
            assert_eq!(
                validate_file_reader("pdf", path, Some("application/pdf"), &mut cursor, 13),
                Err(FileValidationError::ExecutableContent),
                "{path}"
            );
        }
        assert!(
            validate_file_reader(
                "pdf",
                "/download.php",
                Some("application/octet-stream"),
                &mut Cursor::new(b"%PDF-1.7\nbody".to_vec()),
                13,
            )
            .is_ok()
        );
    }
}
