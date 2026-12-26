//! `demo pack-photos` and the reader of the pack: a `.tar.zst` with a manifest and the encoded
//! files. Encoding 276 photos takes longer than the installation budget (§6), so the pack ships
//! the result, and the installation only checks and copies it.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::Path;

use gelyan_types::GelyanError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::data::{DemoPhoto, load_photos};
use super::photos::{
    EncodedOriginal, PhotoCheckReport, blocking, encode_in_order, encoding_options, has_ratio,
    io_err, read_folder, refused,
};
use crate::media::{
    EncodedMediaImage, EncodedMediaSet, EncodedMediaVariant, MAX_MEDIA_UPLOAD_BYTES,
    responsive_widths,
};

const MANIFEST: &str = "manifest.json";
const FORMAT_VERSION: u32 = 1;
/// The manifest of 276 photos weighs about 500 KB.
const MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;
/// Everything an archive may hold once decompressed (the media budget of §6).
const MAX_UNPACKED_BYTES: u64 = 1024 * 1024 * 1024;
const ZSTD_LEVEL: i32 = 3;

const ORIGIN: &str = "AI-generated";
const TOOL: &str = "Nano Banana 3";
const LICENCE: &str = "CC0-1.0";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackManifest {
    format_version: u32,
    photos: Vec<PackedPhoto>,
}

/// One photo of the pack. The first of `files` is the photo itself, resized, as WebP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackedPhoto {
    /// Name in `photos.csv`.
    file: String,
    origin: String,
    tool: String,
    /// `YYYY-MM-DD`, or `YYYY-MM` when only the month is documented.
    date: String,
    /// `signature` (time stamp inside the original) or `documentation`.
    date_source: String,
    licence: String,
    files: Vec<PackedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackedFile {
    path: String,
    width: u32,
    height: u32,
    size: u64,
    sha256: String,
}

/// Result of `demo pack-photos`: what the release needs, and what is still missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PhotoPackReport {
    pub photos: usize,
    pub missing_photos: Vec<String>,
    /// Photos dated by the repository documents, because the file carries no date.
    pub dated_by_documentation: Vec<String>,
    pub size_bytes: u64,
    pub sha256: String,
}

/// Every file of a photo: the resized photo, then its smaller and AVIF versions.
fn file_path(photo: &DemoPhoto, version: Option<(u32, &str)>) -> String {
    let stem = photo.file.trim_end_matches(".jpg");
    match version {
        None => format!("photos/{stem}.webp"),
        Some((width, format)) => format!("photos/{stem}-{width}w.{format}"),
    }
}

/// Write the photo pack (`gelyan-cli demo pack-photos`). An invalid photo or an unknown date is
/// always refused. Absent photos are refused too, unless `allow_missing` asks for a provisional
/// pack.
pub async fn pack_demo_photos(
    dir: &Path,
    out: &Path,
    allow_missing: bool,
) -> Result<PhotoPackReport, GelyanError> {
    let folder = read_folder(dir).await?;
    ensure_valid(&folder.report)?;
    let missing_photos = folder.report.empty_slots();
    if !allow_missing && !missing_photos.is_empty() {
        return Err(refused(
            "demo_photos_missing",
            format!(
                "{} photos are missing (first: {}). List them with `demo check-photos`, or pass --allow-missing for a provisional pack",
                missing_photos.len(),
                missing_photos.first().map_or("", String::as_str)
            ),
        ));
    }

    let mut packed = Vec::new();
    let mut contents: Vec<Vec<u8>> = Vec::new();
    let mut dated_by_documentation = Vec::new();
    encode_in_order(folder.photos, async |original: EncodedOriginal| {
        let EncodedOriginal {
            photo,
            set,
            embedded_date,
        } = original;
        let (date, date_source) = match (embedded_date, photo.documented_date.clone()) {
            (Some(date), _) => (date, "signature"),
            (None, Some(date)) => {
                dated_by_documentation.push(photo.file.clone());
                (date, "documentation")
            }
            (None, None) => {
                return Err(refused(
                    "demo_photo_origin_incomplete",
                    format!(
                        "{} carries no date and photos.csv documents none",
                        photo.file
                    ),
                ));
            }
        };
        let mut files = Vec::new();
        let versions = set
            .variants
            .into_iter()
            .map(|v| (Some((v.width, v.format)), v.width, v.height, v.bytes));
        for (version, width, height, bytes) in
            std::iter::once((None, set.main.width, set.main.height, set.main.bytes)).chain(versions)
        {
            files.push(PackedFile {
                path: file_path(&photo, version),
                width,
                height,
                size: bytes.len() as u64,
                sha256: hex::encode(Sha256::digest(&bytes)),
            });
            contents.push(bytes);
        }
        packed.push(PackedPhoto {
            file: photo.file,
            origin: ORIGIN.to_owned(),
            tool: TOOL.to_owned(),
            date,
            date_source: date_source.to_owned(),
            licence: LICENCE.to_owned(),
            files,
        });
        Ok(())
    })
    .await?;

    let photos = packed.len();
    let manifest = PackManifest {
        format_version: FORMAT_VERSION,
        photos: packed,
    };
    let out = out.to_owned();
    let (size_bytes, sha256) = blocking(move || write_archive(&out, &manifest, &contents)).await?;
    Ok(PhotoPackReport {
        photos,
        missing_photos,
        dated_by_documentation,
        size_bytes,
        sha256,
    })
}

/// A photo that is present must be usable.
pub(super) fn ensure_valid(report: &PhotoCheckReport) -> Result<(), GelyanError> {
    let invalid = report.invalid();
    if invalid.is_empty() {
        return Ok(());
    }
    Err(refused(
        "demo_photos_invalid",
        format!(
            "unusable photos: {}. `demo check-photos` says why",
            invalid.join(", ")
        ),
    ))
}

fn write_archive(
    out: &Path,
    manifest: &PackManifest,
    contents: &[Vec<u8>],
) -> Result<(u64, String), GelyanError> {
    let failed = |err: std::io::Error| io_err("cannot write", out, &err);
    // Written next to the target, then renamed: `out` is never half a pack.
    let mut partial = out.as_os_str().to_owned();
    partial.push(".part");
    let partial = Path::new(&partial);
    let written = (|| {
        let encoder = zstd::Encoder::new(BufWriter::new(File::create(partial)?), ZSTD_LEVEL)?;
        let mut archive = tar::Builder::new(encoder);
        let mut manifest_json = serde_json::to_vec_pretty(manifest)?;
        manifest_json.push(b'\n');
        let files = manifest.photos.iter().flat_map(|photo| &photo.files);
        append(&mut archive, MANIFEST, &manifest_json)?;
        for (file, bytes) in files.zip(contents) {
            append(&mut archive, &file.path, bytes)?;
        }
        archive.into_inner()?.finish()?.flush()?;
        digest_file(partial)
    })();
    match written {
        Ok((size, digest)) => {
            std::fs::rename(partial, out).map_err(failed)?;
            Ok((size, digest))
        }
        Err(err) => {
            let _ = std::fs::remove_file(partial);
            Err(failed(err))
        }
    }
}

/// Same input, same archive: no user, no time.
fn append<W: Write>(
    archive: &mut tar::Builder<W>,
    path: &str,
    bytes: &[u8],
) -> std::io::Result<()> {
    let mut header = tar::Header::new_ustar();
    header.set_size(bytes.len() as u64);
    header.set_mode(0o644);
    header.set_uid(0);
    header.set_gid(0);
    header.set_mtime(0);
    archive.append_data(&mut header, path, bytes)
}

/// Size and SHA-256 of a file.
pub(super) fn digest_file(path: &Path) -> std::io::Result<(u64, String)> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 1024 * 1024];
    let mut size = 0;
    loop {
        let read = file.read(&mut buffer)?;
        let Some(chunk) = buffer.get(..read).filter(|chunk| !chunk.is_empty()) else {
            return Ok((size, hex::encode(hasher.finalize())));
        };
        hasher.update(chunk);
        size += read as u64;
    }
}

/// The photos of a pack, fully verified and in display order.
pub(super) struct PhotoPack {
    pub photos: Vec<(DemoPhoto, EncodedMediaSet)>,
    pub missing: Vec<String>,
}

/// Read a pack in memory. Nothing is extracted to the disk, and nothing is returned before the
/// last byte is verified.
pub(super) async fn read_pack(path: &Path) -> Result<PhotoPack, GelyanError> {
    let path = path.to_owned();
    blocking(move || read_pack_blocking(&path)).await
}

fn invalid(message: impl std::fmt::Display) -> GelyanError {
    refused("demo_photo_pack_invalid", format!("photo pack: {message}"))
}

fn read_pack_blocking(path: &Path) -> Result<PhotoPack, GelyanError> {
    let file = File::open(path).map_err(|e| io_err("cannot open", path, &e))?;
    let decoder = zstd::Decoder::new(file).map_err(invalid)?;
    let mut archive = tar::Archive::new(decoder.take(MAX_UNPACKED_BYTES));
    // Raw: the extension entries that carry long names or links are seen, and refused, as such.
    let mut entries = archive.entries().map_err(invalid)?.raw(true);

    let first = entries
        .next()
        .ok_or_else(|| invalid("empty archive"))?
        .map_err(invalid)?;
    let manifest_json = read_entry(first, |path, size| {
        if path != MANIFEST || size > MAX_MANIFEST_BYTES {
            return Err(invalid("the first entry must be the manifest"));
        }
        Ok(())
    })?
    .1;
    let manifest: PackManifest = serde_json::from_slice(&manifest_json).map_err(invalid)?;
    let expected = expected_files(&manifest, load_photos()?)?;

    let mut contents: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for entry in entries {
        let (name, bytes) = read_entry(entry.map_err(invalid)?, |name, size| {
            match expected.get(name) {
                Some(file) if file.size == size && !contents.contains_key(name) => Ok(()),
                Some(_) => Err(invalid(format!("'{name}' is repeated or has another size"))),
                None => Err(invalid(format!("'{name}' is not in the manifest"))),
            }
        })?;
        if expected.get(&name).map(|file| file.sha256.as_str())
            != Some(hex::encode(Sha256::digest(&bytes)).as_str())
        {
            return Err(invalid(format!("'{name}' does not match its SHA-256")));
        }
        contents.insert(name, bytes);
    }

    let mut packed: BTreeMap<String, PackedPhoto> = manifest
        .photos
        .into_iter()
        .map(|photo| (photo.file.clone(), photo))
        .collect();
    let mut pack = PhotoPack {
        photos: Vec::new(),
        missing: Vec::new(),
    };
    for photo in load_photos()? {
        match packed.remove(&photo.file) {
            Some(entry) => {
                let set = media_set(&entry, &mut contents)?;
                pack.photos.push((photo, set));
            }
            None => pack.missing.push(photo.file),
        }
    }
    pack.missing.sort();
    Ok(pack)
}

/// Read one entry after `accept` agreed with its exact name and size. Only plain files pass.
fn read_entry<R: Read>(
    mut entry: tar::Entry<'_, R>,
    accept: impl FnOnce(&str, u64) -> Result<(), GelyanError>,
) -> Result<(String, Vec<u8>), GelyanError> {
    let name = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
    if entry.header().entry_type() != tar::EntryType::Regular {
        return Err(invalid(format!("'{name}' is not a plain file")));
    }
    let size = entry.size();
    accept(&name, size)?;
    let mut bytes = Vec::new();
    entry.read_to_end(&mut bytes).map_err(invalid)?;
    if bytes.len() as u64 != size {
        return Err(invalid(format!("'{name}' is cut short")));
    }
    Ok((name, bytes))
}

/// Check the manifest against the embedded photo list, and index its files by path. The paths are
/// computed here, so an absolute one or a `..` can never be accepted.
fn expected_files(
    manifest: &PackManifest,
    photos: Vec<DemoPhoto>,
) -> Result<BTreeMap<String, PackedFile>, GelyanError> {
    if manifest.format_version != FORMAT_VERSION {
        return Err(invalid("unknown format version"));
    }
    let known: BTreeMap<String, DemoPhoto> = photos
        .into_iter()
        .filter(|photo| photo.accepted)
        .map(|photo| (photo.file.clone(), photo))
        .collect();
    let mut expected = BTreeMap::new();
    for packed in &manifest.photos {
        let photo = known
            .get(&packed.file)
            .ok_or_else(|| invalid(format!("unknown photo '{}'", packed.file)))?;
        let fail = |what: &str| invalid(format!("'{}': {what}", packed.file));
        if [
            &packed.origin,
            &packed.tool,
            &packed.date,
            &packed.date_source,
            &packed.licence,
        ]
        .into_iter()
        .any(|value| value.trim().is_empty())
        {
            return Err(fail("incomplete origin"));
        }
        let main = packed.files.first().ok_or_else(|| fail("no file"))?;
        let options = encoding_options(photo);
        if !has_ratio((main.width, main.height), photo.ratio)
            || main.width > options.max_width
            || main.height > options.max_height
        {
            return Err(fail("wrong dimensions"));
        }
        let mut wanted = vec![(main.width, file_path(photo, None))];
        for width in responsive_widths(options.widths, main.width) {
            if width < main.width {
                wanted.push((width, file_path(photo, Some((width, "webp")))));
            }
            wanted.push((width, file_path(photo, Some((width, "avif")))));
        }
        let actual: Vec<_> = packed
            .files
            .iter()
            .map(|file| (file.width, file.path.clone()))
            .collect();
        if actual != wanted {
            return Err(fail("unexpected list of files"));
        }
        for file in &packed.files {
            if file.size > MAX_MEDIA_UPLOAD_BYTES as u64
                || !has_ratio((file.width, file.height), photo.ratio)
            {
                return Err(fail("oversized or deformed file"));
            }
            if expected.insert(file.path.clone(), file.clone()).is_some() {
                return Err(fail("listed twice"));
            }
        }
    }
    Ok(expected)
}

fn media_set(
    packed: &PackedPhoto,
    contents: &mut BTreeMap<String, Vec<u8>>,
) -> Result<EncodedMediaSet, GelyanError> {
    let mut main = None;
    let mut variants = Vec::new();
    for file in &packed.files {
        let bytes = contents
            .remove(&file.path)
            .ok_or_else(|| invalid(format!("'{}' is missing", file.path)))?;
        let (format, mime_type) = if file.path.ends_with(".avif") {
            ("avif", "image/avif")
        } else {
            ("webp", "image/webp")
        };
        // The media are served as they are: their content must be what the name says.
        let announced = Some((file.width, file.height));
        let genuine = if format == "avif" {
            avif_dimensions(&bytes) == announced
        } else {
            crate::media::webp_dimensions(&bytes) == announced
                && crate::media::decoded_webp_dimensions(&bytes) == announced
        };
        if !genuine {
            return Err(invalid(format!("'{}' is not the image it says", file.path)));
        }
        if main.is_none() {
            main = Some(EncodedMediaImage {
                bytes,
                mime_type,
                extension: "webp",
                width: file.width,
                height: file.height,
            });
        } else {
            variants.push(EncodedMediaVariant {
                format,
                mime_type,
                width: file.width,
                height: file.height,
                bytes,
            });
        }
    }
    let main = main.ok_or_else(|| invalid(format!("'{}': no file", packed.file)))?;
    Ok(EncodedMediaSet { main, variants })
}

/// Boxes of an ISO media file, each with its type and content. Nothing when one is cut short.
fn boxes(mut bytes: &[u8]) -> Option<Vec<(&[u8], &[u8])>> {
    let mut found = Vec::new();
    while !bytes.is_empty() {
        let size = u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
        found.push((bytes.get(4..8)?, bytes.get(8..size)?));
        bytes = bytes.get(size..)?;
    }
    Some(found)
}

/// Dimensions of a complete AVIF file. No AV1 decoder is available: this proves that the file is
/// whole and well-formed, not that its pixels are.
fn avif_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    fn child<'a>(content: &'a [u8], kind: &[u8]) -> Option<&'a [u8]> {
        boxes(content)?
            .into_iter()
            .find_map(|(found, body)| (found == kind).then_some(body))
    }
    if !child(bytes, b"ftyp")?.starts_with(b"avif") || child(bytes, b"mdat")?.is_empty() {
        return None;
    }
    // `meta` and `ispe` start with four bytes of version and flags.
    let properties = child(child(child(bytes, b"meta")?.get(4..)?, b"iprp")?, b"ipco")?;
    let size = child(properties, b"ispe")?;
    let side = |at: usize| Some(u32::from_be_bytes(size.get(at..at + 4)?.try_into().ok()?));
    Some((side(4)?, side(8)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pack_with_a_photo_still_to_generate_is_refused() {
        let mut photos = load_photos().expect("photos");
        photos.truncate(1);
        let photo = &photos[0];
        let (width, height) = (photo.ratio.0 * 10, photo.ratio.1 * 10);
        let file = |path: String, width: u32| PackedFile {
            path,
            width,
            height: width * photo.ratio.1 / photo.ratio.0,
            size: 1,
            sha256: String::new(),
        };
        let mut files = vec![file(file_path(photo, None), width)];
        for width in responsive_widths(encoding_options(photo).widths, width) {
            files.push(file(file_path(photo, Some((width, "avif"))), width));
        }
        assert_eq!(files[0].height, height);
        let manifest = PackManifest {
            format_version: FORMAT_VERSION,
            photos: vec![PackedPhoto {
                file: photo.file.clone(),
                origin: ORIGIN.to_owned(),
                tool: TOOL.to_owned(),
                date: "2026-12".to_owned(),
                date_source: "documentation".to_owned(),
                licence: LICENCE.to_owned(),
                files,
            }],
        };
        expected_files(&manifest, photos.clone()).expect("accepted photo");
        photos[0].accepted = false;
        let err = expected_files(&manifest, photos).expect_err("refused");
        assert!(err.to_string().contains("unknown photo"), "{err}");
    }
}
