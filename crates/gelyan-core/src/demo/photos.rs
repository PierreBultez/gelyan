//! `demo check-photos`: compare a folder of originals with the expected photos. Reads only.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use gelyan_types::GelyanError;
use serde::Serialize;
use time::OffsetDateTime;

use super::data::{DemoPhoto, load_photos};
use crate::media::{EncodedMediaSet, MAX_MEDIA_UPLOAD_BYTES, MediaEncodingOptions};

/// What `demo check-photos` found. Every list holds file names, in alphabetical order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PhotoCheckReport {
    /// Accepted photos present and valid.
    pub valid: usize,
    /// Accepted photos that are absent.
    pub missing: Vec<String>,
    /// Photos the owner has not accepted yet, absent.
    pub to_generate: Vec<String>,
    /// Files present for a photo that is still to generate. They are never used.
    pub not_accepted: Vec<String>,
    /// Files that match no expected name.
    pub unexpected: Vec<String>,
    pub unreadable: Vec<String>,
    pub too_small: Vec<String>,
    /// More than 1 % away from the expected proportions.
    pub wrong_ratio: Vec<String>,
}

impl PhotoCheckReport {
    /// Photos that are present, accepted and unusable.
    #[must_use]
    pub fn invalid(&self) -> Vec<&str> {
        [&self.unreadable, &self.too_small, &self.wrong_ratio]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect()
    }

    /// Every accepted photo is there and valid, and nothing else needs a correction.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.missing.is_empty() && self.unexpected.is_empty() && self.invalid().is_empty()
    }

    /// Photos the shop will show as an empty slot.
    #[must_use]
    pub fn empty_slots(&self) -> Vec<String> {
        let mut all: Vec<String> = [&self.missing, &self.to_generate, &self.not_accepted]
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        all.sort();
        all
    }
}

/// The usable originals of a folder.
pub(super) struct PhotoFolder {
    pub report: PhotoCheckReport,
    /// Valid photos, in display order.
    pub photos: Vec<(DemoPhoto, PathBuf)>,
}

pub(super) fn io_err(what: &str, path: &Path, err: &std::io::Error) -> GelyanError {
    GelyanError::Internal {
        message: format!("{what} {}: {err}", path.display()),
    }
}

pub(super) fn refused(code: &str, message: String) -> GelyanError {
    GelyanError::Validation {
        code: code.to_owned(),
        message,
        fields: BTreeMap::new(),
    }
}

/// Compare `dir` with the expected photos (`gelyan-cli demo check-photos`). Changes nothing.
pub async fn check_demo_photos(dir: &Path) -> Result<PhotoCheckReport, GelyanError> {
    Ok(read_folder(dir).await?.report)
}

pub(super) async fn read_folder(dir: &Path) -> Result<PhotoFolder, GelyanError> {
    let dir = dir.to_owned();
    blocking(move || read_folder_blocking(&dir, load_photos()?)).await
}

pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, GelyanError> + Send + 'static,
) -> Result<T, GelyanError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|err| GelyanError::Internal {
            message: format!("demo photo task failed: {err}"),
        })?
}

enum Verdict {
    Valid,
    Unreadable,
    TooSmall,
    WrongRatio,
}

fn read_folder_blocking(dir: &Path, expected: Vec<DemoPhoto>) -> Result<PhotoFolder, GelyanError> {
    let mut present = BTreeSet::new();
    for entry in std::fs::read_dir(dir).map_err(|e| io_err("cannot read folder", dir, &e))? {
        let entry = entry.map_err(|e| io_err("cannot read folder", dir, &e))?;
        present.insert(entry.file_name().to_string_lossy().into_owned());
    }
    let mut report = PhotoCheckReport::default();
    let mut candidates = Vec::new();
    for photo in expected {
        match (present.remove(&photo.file), photo.accepted) {
            (true, true) => candidates.push(photo),
            (true, false) => report.not_accepted.push(photo.file),
            (false, true) => report.missing.push(photo.file),
            (false, false) => report.to_generate.push(photo.file),
        }
    }
    report.unexpected = present.into_iter().collect();

    // Decoding is what takes time: one thread per core, bounded.
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().min(8));
    let mut verdicts: Vec<(usize, Verdict)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(photo) = candidates.get(index) else {
                            return done;
                        };
                        done.push((index, inspect(photo, &dir.join(&photo.file))));
                    }
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| {
                worker.join().map_err(|_| GelyanError::Internal {
                    message: "a photo check stopped unexpectedly".to_owned(),
                })
            })
            .collect::<Result<Vec<_>, _>>()
    })?
    .into_iter()
    .flatten()
    .collect();
    verdicts.sort_by_key(|(index, _)| *index);

    let mut photos = Vec::new();
    for (photo, (_, verdict)) in candidates.into_iter().zip(verdicts) {
        match verdict {
            Verdict::Valid => {
                let path = dir.join(&photo.file);
                photos.push((photo, path));
            }
            Verdict::Unreadable => report.unreadable.push(photo.file),
            Verdict::TooSmall => report.too_small.push(photo.file),
            Verdict::WrongRatio => report.wrong_ratio.push(photo.file),
        }
    }
    report.valid = photos.len();
    for names in [
        &mut report.missing,
        &mut report.to_generate,
        &mut report.not_accepted,
        &mut report.unreadable,
        &mut report.too_small,
        &mut report.wrong_ratio,
    ] {
        names.sort();
    }
    Ok(PhotoFolder { report, photos })
}

fn inspect(photo: &DemoPhoto, path: &Path) -> Verdict {
    let Ok(bytes) = read_original(path) else {
        return Verdict::Unreadable;
    };
    // The decoder fills the end of a cut photo with grey instead of refusing it.
    if !is_complete_jpeg(&bytes) {
        return Verdict::Unreadable;
    }
    let Ok((width, height)) = crate::media::decoded_dimensions(&bytes) else {
        return Verdict::Unreadable;
    };
    if width < photo.min_size.0 || height < photo.min_size.1 {
        Verdict::TooSmall
    } else if !has_ratio((width, height), photo.ratio) {
        Verdict::WrongRatio
    } else {
        Verdict::Valid
    }
}

/// The image data of a JPEG is closed by an end marker. The one of an embedded thumbnail, in the
/// segments before the image data, does not count.
fn is_complete_jpeg(bytes: &[u8]) -> bool {
    const START_OF_SCAN: u8 = 0xda;
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return false;
    }
    let mut at = 2;
    while let Some(&[0xff, marker, high, low]) = bytes.get(at..at + 4) {
        if marker == START_OF_SCAN {
            return bytes
                .get(at..)
                .is_some_and(|scan| scan.windows(2).any(|pair| pair == [0xff, 0xd9]));
        }
        at += 2 + usize::from(u16::from_be_bytes([high, low]));
    }
    false
}

/// Within 1 % of `ratio`, in integers.
pub(super) fn has_ratio((width, height): (u32, u32), ratio: (u32, u32)) -> bool {
    let actual = u64::from(width) * u64::from(ratio.1);
    let expected = u64::from(height) * u64::from(ratio.0);
    actual.abs_diff(expected) * 100 <= expected
}

/// Read a regular file within the upload limit. A link is not followed.
fn read_original(path: &Path) -> Result<Vec<u8>, GelyanError> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| io_err("cannot read", path, &e))?;
    if !meta.is_file() || meta.len() > MAX_MEDIA_UPLOAD_BYTES as u64 {
        return Err(refused(
            "demo_photos_invalid",
            format!("{} is not a file of at most 10 MB", path.display()),
        ));
    }
    std::fs::read(path).map_err(|e| io_err("cannot read", path, &e))
}

/// Sizes of the encoded files: the home page images keep more width.
pub(super) fn encoding_options(photo: &DemoPhoto) -> MediaEncodingOptions {
    if photo.is_home_media() {
        MediaEncodingOptions::home()
    } else {
        MediaEncodingOptions::default()
    }
}

/// An original, its date and its encoded files. Encoding works on pixels only, so no metadata of
/// the original can reach them.
pub(super) struct EncodedOriginal {
    pub photo: DemoPhoto,
    pub set: EncodedMediaSet,
    /// Date the file itself carries.
    pub embedded_date: Option<String>,
}

/// Encode the originals and hand them over one by one, in order. This runs in a command line tool,
/// where nobody else waits for the processor: half of the cores work instead of the four an Admin
/// upload may use.
pub(super) async fn encode_in_order<F>(
    photos: Vec<(DemoPhoto, PathBuf)>,
    mut each: F,
) -> Result<(), GelyanError>
where
    F: AsyncFnMut(EncodedOriginal) -> Result<(), GelyanError>,
{
    let width = std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(2, 12));
    let mut waiting = photos.into_iter();
    let mut running = std::collections::VecDeque::new();
    loop {
        while running.len() < width {
            let Some((photo, path)) = waiting.next() else {
                break;
            };
            running.push_back(tokio::task::spawn_blocking(move || {
                let bytes = read_original(&path)?;
                let set =
                    crate::media::process_uploaded_image_set(&bytes, encoding_options(&photo))?;
                Ok(EncodedOriginal {
                    photo,
                    set,
                    embedded_date: signature_date(&bytes, OffsetDateTime::now_utc()),
                })
            }));
        }
        let Some(first) = running.pop_front() else {
            return Ok(());
        };
        let encoded = first.await.map_err(|err| GelyanError::Internal {
            message: format!("demo photo task failed: {err}"),
        })?;
        each(encoded?).await?;
    }
}

/// Day the image was signed, from the RFC 3161 time stamp of its C2PA provenance data. An image
/// made from a reference picture also carries the older stamp of that picture: the latest wins.
fn signature_date(bytes: &[u8], now: OffsetDateTime) -> Option<String> {
    // id-ct-TSTInfo, then the `[0]` tag of its content: a plain mention of the type has no content.
    const TST_INFO: &[u8] = &[
        0x06, 0x0b, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x10, 0x01, 0x04, 0xa0,
    ];
    // GeneralizedTime of 15 characters: `YYYYMMDDhhmmssZ`.
    const GENERALIZED_TIME: &[u8] = &[0x18, 0x0f];
    let today = now.date();
    bytes
        .windows(TST_INFO.len())
        .enumerate()
        .filter(|(_, window)| *window == TST_INFO)
        .filter_map(|(start, _)| {
            let content = bytes.get(start + TST_INFO.len()..)?;
            let content = content.get(..400).unwrap_or(content);
            let at = content
                .windows(2)
                .position(|window| window == GENERALIZED_TIME)?;
            let stamp = std::str::from_utf8(content.get(at + 2..at + 17)?).ok()?;
            let format =
                time::macros::format_description!("[year][month][day][hour][minute][second]Z");
            time::PrimitiveDateTime::parse(stamp, format).ok()
        })
        .map(time::PrimitiveDateTime::date)
        .filter(|date| *date <= today)
        .max()
        .map(|date| date.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ratio_has_one_percent_of_tolerance() {
        assert!(has_ratio((1600, 2000), (4, 5)));
        assert!(has_ratio((1817, 2272), (4, 5)));
        assert!(has_ratio((1616, 2000), (4, 5)));
        assert!(!has_ratio((1617, 2000), (4, 5)));
        assert!(!has_ratio((1583, 2000), (4, 5)));
    }

    #[test]
    fn a_photo_still_to_generate_is_never_used() {
        let dir = tempfile::tempdir().expect("folder");
        let mut expected = load_photos().expect("photos");
        expected.truncate(2);
        for photo in &mut expected {
            photo.accepted = false;
            photo.min_size = (4, 4);
        }
        let (present, absent) = (expected[0].clone(), expected[1].file.clone());
        let (width, height) = present.ratio;
        image::RgbImage::new(width * 4, height * 4)
            .save(dir.path().join(&present.file))
            .expect("photo");

        let folder = read_folder_blocking(dir.path(), expected.clone()).expect("folder");
        assert!(folder.photos.is_empty());
        assert_eq!(folder.report.not_accepted, [present.file.as_str()]);
        assert_eq!(folder.report.to_generate, [absent]);
        assert_eq!(folder.report.empty_slots().len(), 2);

        // The same file is used as soon as its photo is accepted.
        expected[0].accepted = true;
        let folder = read_folder_blocking(dir.path(), expected).expect("folder");
        assert_eq!(folder.report.valid, 1);
        assert_eq!(folder.photos[0].0.file, present.file);
    }

    #[test]
    fn the_latest_signature_date_wins() {
        let now = time::macros::datetime!(2026-12-25 12:00 UTC);
        let stamp = |text: &str| {
            let mut bytes = vec![
                0x06, 0x0b, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x10, 0x01, 0x04, 0xa0,
                0x82, 0x01, 0x10, 0x18, 0x0f,
            ];
            bytes.extend_from_slice(text.as_bytes());
            bytes
        };
        assert_eq!(signature_date(b"no signature", now), None);
        let file = [
            stamp("20261223101500Z"),
            stamp("20261224080000Z"),
            stamp("20271224080000Z"),
        ]
        .concat();
        assert_eq!(signature_date(&file, now).as_deref(), Some("2026-12-24"));
    }
}
