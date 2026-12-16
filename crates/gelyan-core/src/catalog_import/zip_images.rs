//! Safe read-only access to the ZIP of the old shop's image folder (`product-csv-import.md` §5).
//!
//! - Entries are opened **by index** and read into memory; they are never extracted with their
//!   own path, so a crafted name (`../../x`) can never write anywhere.
//! - Entries under `cache/`, `placeholder/` (and `__MACOSX/`) folders are skipped.
//! - Limits: 100,000 entries (checked from the end-of-central-directory record *before* the
//!   directory is parsed), 40 MB unpacked per entry, 10 GB unpacked in total, an
//!   unpacked/packed ratio of 100 per entry. The size and ratio are enforced **while
//!   decompressing**, not only from the (forgeable) header.
//! - Encrypted entries and symbolic links are refused; the type comes from the first bytes
//!   (JPEG, PNG, WebP, GIF), never from the extension.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Archive limits (§5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZipLimits {
    pub max_entries: u64,
    pub max_entry_bytes: u64,
    pub max_total_bytes: u64,
    pub max_ratio: u64,
}

impl Default for ZipLimits {
    fn default() -> Self {
        Self {
            max_entries: 100_000,
            max_entry_bytes: 40 * 1024 * 1024,
            max_total_bytes: 10 * 1024 * 1024 * 1024,
            max_ratio: 100,
        }
    }
}

/// Archive-level problem (`archive_invalid`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveProblem {
    Unreadable,
    TooManyEntries,
    TotalTooLarge,
}

/// Why one entry cannot be used (`image_invalid` when a product refers to it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryProblem {
    Encrypted,
    Symlink,
    TooLarge,
    RatioTooHigh,
    UnsupportedCompression,
    NotAnImage,
    Corrupt,
}

impl EntryProblem {
    /// Entries refused for safety (encryption, links, decompression bombs) rather than
    /// because the file is not a readable image.
    #[must_use]
    pub const fn is_unsafe(self) -> bool {
        matches!(
            self,
            Self::Encrypted
                | Self::Symlink
                | Self::TooLarge
                | Self::RatioTooHigh
                | Self::UnsupportedCompression
        )
    }

    /// French explanation for the report.
    #[must_use]
    pub const fn message_fr(self) -> &'static str {
        match self {
            Self::Encrypted => "le fichier est chiffré dans le ZIP",
            Self::Symlink => "l'entrée du ZIP est un lien symbolique",
            Self::TooLarge => "le fichier dépasse 40 Mo une fois décompressé",
            Self::RatioTooHigh => "le taux de compression du fichier est anormal",
            Self::UnsupportedCompression => {
                "la méthode de compression du fichier n'est pas prise en charge"
            }
            Self::NotAnImage => "le fichier n'est pas une image JPEG, PNG, WebP ou GIF",
            Self::Corrupt => "le fichier est illisible dans le ZIP",
        }
    }
}

/// Image type read from the first bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageKind {
    Jpeg,
    Png,
    Webp,
    Gif,
}

/// Detect the image type from its first bytes.
#[must_use]
pub fn sniff_image(head: &[u8]) -> Option<ImageKind> {
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(ImageKind::Jpeg)
    } else if head.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some(ImageKind::Png)
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some(ImageKind::Gif)
    } else if head.len() >= 12 && head.starts_with(b"RIFF") && &head[8..12] == b"WEBP" {
        Some(ImageKind::Webp)
    } else {
        None
    }
}

/// One usable (or refused) file entry of the archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntryInfo {
    pub index: usize,
    /// Normalised path inside the archive (`/` separators, no leading slash).
    pub path: String,
    pub size: u64,
    pub compressed_size: u64,
    pub problem: Option<EntryProblem>,
}

/// Result of matching a CSV image path against the archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageMatch {
    Found(usize),
    Ambiguous(usize),
    NotFound,
}

/// Index of the archive's files by name, built from the central directory only.
#[derive(Debug, Clone, Default)]
pub struct ZipImageIndex {
    pub entries: Vec<ZipEntryInfo>,
    by_file_name: HashMap<String, Vec<usize>>,
    /// Entries skipped because of an unsafe name (`../`, absolute, control characters).
    pub unsafe_names: u64,
    /// Entries skipped under `cache/`, `placeholder/` or `__MACOSX/`.
    pub ignored_folders: u64,
    pub declared_total_bytes: u64,
}

impl ZipImageIndex {
    /// Build the index of `path`.
    pub fn build(path: &Path, limits: ZipLimits) -> Result<Self, ArchiveProblem> {
        let mut file = File::open(path).map_err(|_| ArchiveProblem::Unreadable)?;
        let declared = declared_entry_count(&mut file).ok_or(ArchiveProblem::Unreadable)?;
        if declared > limits.max_entries {
            return Err(ArchiveProblem::TooManyEntries);
        }
        file.seek(SeekFrom::Start(0))
            .map_err(|_| ArchiveProblem::Unreadable)?;
        let mut archive = zip::ZipArchive::new(file).map_err(|_| ArchiveProblem::Unreadable)?;
        if archive.len() as u64 > limits.max_entries {
            return Err(ArchiveProblem::TooManyEntries);
        }
        let mut index = Self::default();
        for i in 0..archive.len() {
            let entry = archive
                .by_index_raw(i)
                .map_err(|_| ArchiveProblem::Unreadable)?;
            if entry.is_dir() {
                continue;
            }
            let Some(path) = safe_entry_path(entry.name_raw()) else {
                index.unsafe_names += 1;
                continue;
            };
            if path.split('/').any(|seg| {
                seg.eq_ignore_ascii_case("cache")
                    || seg.eq_ignore_ascii_case("placeholder")
                    || seg == "__MACOSX"
            }) {
                index.ignored_folders += 1;
                continue;
            }
            let size = entry.size();
            let compressed = entry.compressed_size();
            index.declared_total_bytes = index.declared_total_bytes.saturating_add(size);
            let problem = if entry.encrypted() {
                Some(EntryProblem::Encrypted)
            } else if entry.is_symlink()
                || entry
                    .unix_mode()
                    .is_some_and(|mode| mode & 0o170_000 == 0o120_000)
            {
                Some(EntryProblem::Symlink)
            } else if !matches!(
                entry.compression(),
                zip::CompressionMethod::Stored | zip::CompressionMethod::Deflated
            ) {
                Some(EntryProblem::UnsupportedCompression)
            } else if size > limits.max_entry_bytes {
                Some(EntryProblem::TooLarge)
            } else if size > compressed.max(1).saturating_mul(limits.max_ratio) {
                Some(EntryProblem::RatioTooHigh)
            } else {
                None
            };
            let file_name = path.rsplit('/').next().unwrap_or(&path).to_owned();
            let pos = index.entries.len();
            index.entries.push(ZipEntryInfo {
                index: i,
                path,
                size,
                compressed_size: compressed,
                problem,
            });
            index.by_file_name.entry(file_name).or_default().push(pos);
        }
        if index.declared_total_bytes > limits.max_total_bytes {
            return Err(ArchiveProblem::TotalTooLarge);
        }
        Ok(index)
    }

    /// Match a CSV image path (§5): full-path suffix first, then the only entry with that
    /// file name; several candidates without a full-path match are ambiguous.
    #[must_use]
    pub fn resolve(&self, csv_path: &str) -> ImageMatch {
        let wanted = super::magento::normalize_image_path(csv_path);
        if wanted.is_empty() {
            return ImageMatch::NotFound;
        }
        let file_name = wanted.rsplit('/').next().unwrap_or(&wanted);
        let Some(candidates) = self.by_file_name.get(file_name) else {
            return ImageMatch::NotFound;
        };
        let suffix = format!("/{wanted}");
        let full: Vec<usize> = candidates
            .iter()
            .copied()
            .filter(|&pos| {
                let p = &self.entries[pos].path;
                *p == wanted || p.ends_with(&suffix)
            })
            .collect();
        match (full.len(), candidates.len()) {
            (1, _) => ImageMatch::Found(full[0]),
            (n, _) if n > 1 => ImageMatch::Ambiguous(n),
            (_, 1) => ImageMatch::Found(candidates[0]),
            (_, n) => ImageMatch::Ambiguous(n),
        }
    }

    #[must_use]
    pub fn entry(&self, pos: usize) -> Option<&ZipEntryInfo> {
        self.entries.get(pos)
    }
}

/// Read one entry fully, with the size and ratio limits enforced while decompressing.
pub fn read_entry_bounded<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    info: &ZipEntryInfo,
    limits: ZipLimits,
) -> Result<Vec<u8>, EntryProblem> {
    if let Some(problem) = info.problem {
        return Err(problem);
    }
    let mut entry = archive
        .by_index(info.index)
        .map_err(|_| EntryProblem::Corrupt)?;
    let ratio_cap = info.compressed_size.max(1).saturating_mul(limits.max_ratio);
    let cap = limits.max_entry_bytes.min(ratio_cap);
    let initial = usize::try_from(info.size.min(cap)).unwrap_or(0);
    let mut out = Vec::with_capacity(initial);
    let mut chunk = [0_u8; 64 * 1024];
    loop {
        let n = entry.read(&mut chunk).map_err(|_| EntryProblem::Corrupt)?;
        if n == 0 {
            break;
        }
        if (out.len() + n) as u64 > cap {
            return Err(if (out.len() + n) as u64 > limits.max_entry_bytes {
                EntryProblem::TooLarge
            } else {
                EntryProblem::RatioTooHigh
            });
        }
        out.extend_from_slice(&chunk[..n]);
    }
    if sniff_image(&out).is_none() {
        return Err(EntryProblem::NotAnImage);
    }
    Ok(out)
}

/// Read the first bytes of an entry and check its real type (dry run of the check).
pub fn sniff_entry<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    info: &ZipEntryInfo,
) -> Result<ImageKind, EntryProblem> {
    if let Some(problem) = info.problem {
        return Err(problem);
    }
    let mut entry = archive
        .by_index(info.index)
        .map_err(|_| EntryProblem::Corrupt)?;
    let mut head = [0_u8; 16];
    let mut filled = 0;
    while filled < head.len() {
        let n = entry
            .read(&mut head[filled..])
            .map_err(|_| EntryProblem::Corrupt)?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    sniff_image(&head[..filled]).ok_or(EntryProblem::NotAnImage)
}

/// Open the archive for reading entries by index.
pub fn open_archive(path: &Path) -> Result<zip::ZipArchive<File>, ArchiveProblem> {
    let file = File::open(path).map_err(|_| ArchiveProblem::Unreadable)?;
    zip::ZipArchive::new(file).map_err(|_| ArchiveProblem::Unreadable)
}

/// Normalise an entry name, refusing absolute paths, `..`, drive letters and control chars.
fn safe_entry_path(raw: &[u8]) -> Option<String> {
    let name = std::str::from_utf8(raw).ok()?;
    if name.is_empty() || name.chars().any(char::is_control) {
        return None;
    }
    let unified = name.replace('\\', "/");
    if unified.starts_with('/') || unified.as_bytes().get(1) == Some(&b':') {
        return None;
    }
    let mut parts = Vec::new();
    for seg in unified.split('/') {
        match seg {
            "" | "." => {}
            ".." => return None,
            s => parts.push(s),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Number of entries announced by the end-of-central-directory record (ZIP64 aware), read
/// before the directory itself so a forged archive cannot make the parser allocate for
/// millions of entries.
fn declared_entry_count(file: &mut File) -> Option<u64> {
    const EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
    const LOCATOR_SIG: [u8; 4] = [0x50, 0x4b, 0x06, 0x07];
    const ZIP64_EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x06, 0x06];
    let len = file.seek(SeekFrom::End(0)).ok()?;
    let tail_len = len.min(22 + 65_535 + 20);
    file.seek(SeekFrom::Start(len - tail_len)).ok()?;
    let mut tail = vec![0_u8; usize::try_from(tail_len).ok()?];
    file.read_exact(&mut tail).ok()?;
    let pos = (0..tail.len().saturating_sub(21))
        .rev()
        .find(|&i| tail[i..i + 4] == EOCD_SIG)?;
    let total16 = u16::from_le_bytes([tail[pos + 10], tail[pos + 11]]);
    if total16 != 0xFFFF {
        return Some(u64::from(total16));
    }
    let loc = pos.checked_sub(20)?;
    if tail[loc..loc + 4] != LOCATOR_SIG {
        return Some(u64::from(total16));
    }
    let mut off = [0_u8; 8];
    off.copy_from_slice(&tail[loc + 8..loc + 16]);
    let record_at = u64::from_le_bytes(off);
    file.seek(SeekFrom::Start(record_at)).ok()?;
    let mut record = [0_u8; 56];
    file.read_exact(&mut record).ok()?;
    if record[..4] != ZIP64_EOCD_SIG {
        return None;
    }
    let mut total = [0_u8; 8];
    total.copy_from_slice(&record[32..40]);
    Some(u64::from_le_bytes(total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffing_uses_bytes_not_extensions() {
        assert_eq!(
            sniff_image(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some(ImageKind::Jpeg)
        );
        assert_eq!(sniff_image(b"\x89PNG\r\n\x1a\n...."), Some(ImageKind::Png));
        assert_eq!(sniff_image(b"GIF89a..."), Some(ImageKind::Gif));
        assert_eq!(sniff_image(b"RIFF\0\0\0\0WEBPVP8 "), Some(ImageKind::Webp));
        assert_eq!(sniff_image(b"#!/bin/sh\nrm -rf /"), None);
        assert_eq!(sniff_image(b"<?php echo 1; ?>"), None);
    }

    #[test]
    fn unsafe_entry_names_are_refused() {
        for bad in [
            &b"../evil.jpg"[..],
            b"a/../../evil.jpg",
            b"/etc/passwd",
            b"C:\\x.jpg",
            b"a\x00b.jpg",
            b"..\\evil.jpg",
        ] {
            assert_eq!(
                safe_entry_path(bad),
                None,
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
        assert_eq!(
            safe_entry_path(b"./m/e//mesh.jpg").as_deref(),
            Some("m/e/mesh.jpg")
        );
        assert_eq!(
            safe_entry_path(b"m\\e\\mesh.jpg").as_deref(),
            Some("m/e/mesh.jpg")
        );
    }

    fn index_of(paths: &[&str]) -> ZipImageIndex {
        let mut index = ZipImageIndex::default();
        for (i, p) in paths.iter().enumerate() {
            let pos = index.entries.len();
            index.entries.push(ZipEntryInfo {
                index: i,
                path: (*p).to_owned(),
                size: 10,
                compressed_size: 10,
                problem: None,
            });
            let name = p.rsplit('/').next().unwrap().to_owned();
            index.by_file_name.entry(name).or_default().push(pos);
        }
        index
    }

    /// Review R11: a header that understates the uncompressed size (forged archive) passes
    /// the central-directory checks, so the limit must hold while decompressing.
    #[test]
    fn understated_header_sizes_are_caught_while_decompressing() {
        use std::io::Write;
        let mut payload = b"\x89PNG\r\n\x1a\n".to_vec();
        payload.resize(8 * 1024 * 1024, 0);
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        writer
            .start_file(
                "bomb.png",
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
        writer.write_all(&payload).unwrap();
        let mut bytes = writer.finish().unwrap().into_inner();
        let forged: u32 = 1_000;
        // Local header: uncompressed size at offset 22. Central directory entry: offset 24.
        assert_eq!(&bytes[..4], b"PK\x03\x04");
        bytes[22..26].copy_from_slice(&forged.to_le_bytes());
        let cd = bytes.windows(4).rposition(|w| w == b"PK\x01\x02").unwrap();
        bytes[cd + 24..cd + 28].copy_from_slice(&forged.to_le_bytes());

        let path = std::env::temp_dir().join(format!("gelyan-r11-{}.zip", uuid::Uuid::now_v7()));
        std::fs::write(&path, &bytes).unwrap();
        let limits = ZipLimits::default();
        let index = ZipImageIndex::build(&path, limits).unwrap();
        let info = index.entry(0).unwrap().clone();
        assert_eq!(
            info.size,
            u64::from(forged),
            "the forged size is what the index sees"
        );
        assert_eq!(info.problem, None, "nothing in the headers gives it away");
        let mut archive = open_archive(&path).unwrap();
        let read = read_entry_bounded(&mut archive, &info, limits);
        let _ = std::fs::remove_file(&path);
        assert!(
            matches!(
                read,
                Err(EntryProblem::RatioTooHigh | EntryProblem::TooLarge | EntryProblem::Corrupt)
            ),
            "{:?}",
            read.as_ref().map(Vec::len)
        );
    }

    #[test]
    fn matching_prefers_full_paths_then_unique_names() {
        let index = index_of(&[
            "pub/media/catalog/product/m/e/mesh.jpg",
            "other/x/mesh.jpg",
            "flat/pull.png",
            "a/dup.jpg",
            "b/dup.jpg",
        ]);
        assert_eq!(index.resolve("/m/e/mesh.jpg"), ImageMatch::Found(0));
        assert_eq!(index.resolve("/p/u/pull.png"), ImageMatch::Found(2));
        assert_eq!(index.resolve("/d/u/dup.jpg"), ImageMatch::Ambiguous(2));
        assert_eq!(index.resolve("/a/dup.jpg"), ImageMatch::Found(3));
        assert_eq!(index.resolve("/n/o/none.jpg"), ImageMatch::NotFound);
        assert_eq!(index.resolve(""), ImageMatch::NotFound);
    }
}
