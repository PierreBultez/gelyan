//! Images of the import (`product-csv-import.md` §5): resolution in the ZIP, digest of the
//! source file, and **one** decode/encode per distinct file per import, cached in the import's
//! private `work/` folder. Blocking work (inflate, decode, encode) runs on the blocking pool;
//! nothing here runs inside a SQL transaction.

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gelyan_ext::MediaStorage;
use gelyan_types::GelyanError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::zip_images::{
    ArchiveProblem, EntryProblem, ImageMatch, ZipImageIndex, ZipLimits, read_entry_bounded,
};
use crate::media::{
    StagedProductMedia, StoredMediaVariant, delete_blobs, process_import_image_set,
    variant_storage_key,
};

pub type Sha256Digest = [u8; 32];

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedFile {
    mime_type: String,
    extension: String,
    width: u32,
    height: u32,
    file: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedSet {
    main: CachedFile,
    variants: Vec<(String, CachedFile)>,
}

/// The image archive of one import.
pub struct ImageStore {
    index: Option<ZipImageIndex>,
    archive: Option<zip::ZipArchive<File>>,
    limits: ZipLimits,
    digests: HashMap<usize, Result<Sha256Digest, EntryProblem>>,
    work_dir: PathBuf,
}

/// Shared handle used from async code.
pub type SharedImageStore = Arc<Mutex<ImageStore>>;

impl ImageStore {
    /// Open the archive (`None`: the import has no ZIP).
    pub fn open(zip: Option<&Path>, work_dir: PathBuf) -> Result<Self, ArchiveProblem> {
        let limits = ZipLimits::default();
        let (index, archive) = match zip {
            Some(path) => {
                let index = ZipImageIndex::build(path, limits)?;
                let archive = super::zip_images::open_archive(path)?;
                (Some(index), Some(archive))
            }
            None => (None, None),
        };
        Ok(Self {
            index,
            archive,
            limits,
            digests: HashMap::new(),
            work_dir,
        })
    }

    #[must_use]
    pub fn has_archive(&self) -> bool {
        self.index.is_some()
    }

    #[must_use]
    pub fn index(&self) -> Option<&ZipImageIndex> {
        self.index.as_ref()
    }

    #[must_use]
    pub fn resolve(&self, csv_path: &str) -> ImageMatch {
        self.index
            .as_ref()
            .map_or(ImageMatch::NotFound, |i| i.resolve(csv_path))
    }

    fn read(&mut self, pos: usize) -> Result<Vec<u8>, EntryProblem> {
        let info = self
            .index
            .as_ref()
            .and_then(|i| i.entry(pos))
            .cloned()
            .ok_or(EntryProblem::Corrupt)?;
        let archive = self.archive.as_mut().ok_or(EntryProblem::Corrupt)?;
        read_entry_bounded(archive, &info, self.limits)
    }

    /// SHA-256 of the source file (blocking: reads the entry, bounded).
    pub fn digest(&mut self, pos: usize) -> Result<Sha256Digest, EntryProblem> {
        if let Some(d) = self.digests.get(&pos) {
            return *d;
        }
        let result = self.read(pos).map(|bytes| sha256(&bytes));
        self.digests.insert(pos, result);
        result
    }

    /// Digest computed by [`Self::prepare`] (no I/O).
    #[must_use]
    pub fn cached_digest(&self, pos: usize) -> Option<Result<Sha256Digest, EntryProblem>> {
        self.digests.get(&pos).copied()
    }

    /// Resolve and digest every image path of a batch (blocking).
    pub fn prepare(&mut self, paths: &[String]) {
        for path in paths {
            if let ImageMatch::Found(pos) = self.resolve(path) {
                let _ = self.digest(pos);
            }
        }
    }

    fn cache_dir(&self, sha: &Sha256Digest) -> PathBuf {
        self.work_dir.join(hex::encode(sha))
    }

    /// Decode and encode the file once per import (blocking). `Ok(false)`: not a usable image.
    pub fn ensure_encoded(&mut self, pos: usize) -> Result<bool, GelyanError> {
        let Ok(sha) = self.digest(pos) else {
            return Ok(false);
        };
        let dir = self.cache_dir(&sha);
        if dir.join("set.json").exists() {
            return Ok(true);
        }
        if dir.join("invalid").exists() {
            return Ok(false);
        }
        std::fs::create_dir_all(&dir).map_err(super::files::io_err)?;
        let Ok(bytes) = self.read(pos) else {
            return Ok(false);
        };
        let max = usize::try_from(self.limits.max_entry_bytes).unwrap_or(usize::MAX);
        let encoded = match process_import_image_set(&bytes, max) {
            Ok(e) => e,
            Err(_) => {
                std::fs::write(dir.join("invalid"), b"").map_err(super::files::io_err)?;
                return Ok(false);
            }
        };
        let main_file = format!("main.{}", encoded.main.extension);
        std::fs::write(dir.join(&main_file), &encoded.main.bytes).map_err(super::files::io_err)?;
        let mut variants = Vec::new();
        for (i, v) in encoded.variants.iter().enumerate() {
            let file = format!("v{i}.{}", v.format);
            std::fs::write(dir.join(&file), &v.bytes).map_err(super::files::io_err)?;
            variants.push((
                v.format.to_owned(),
                CachedFile {
                    mime_type: v.mime_type.to_owned(),
                    extension: v.format.to_owned(),
                    width: v.width,
                    height: v.height,
                    file,
                },
            ));
        }
        let set = CachedSet {
            main: CachedFile {
                mime_type: encoded.main.mime_type.to_owned(),
                extension: encoded.main.extension.to_owned(),
                width: encoded.main.width,
                height: encoded.main.height,
                file: main_file,
            },
            variants,
        };
        let json = serde_json::to_vec(&set).map_err(|e| GelyanError::Internal {
            message: format!("image cache serialization failed: {e}"),
        })?;
        let tmp = dir.join("set.json.tmp");
        std::fs::write(&tmp, json).map_err(super::files::io_err)?;
        std::fs::rename(tmp, dir.join("set.json")).map_err(super::files::io_err)?;
        Ok(true)
    }

    #[must_use]
    pub fn work_dir(&self) -> &Path {
        &self.work_dir
    }
}

/// Run blocking image work on the blocking pool.
pub async fn with_store<T: Send + 'static>(
    store: &SharedImageStore,
    f: impl FnOnce(&mut ImageStore) -> T + Send + 'static,
) -> Result<T, GelyanError> {
    let store = Arc::clone(store);
    tokio::task::spawn_blocking(move || {
        let mut guard = store.lock().map_err(|_| GelyanError::Internal {
            message: "image store lock poisoned".to_owned(),
        })?;
        Ok(f(&mut guard))
    })
    .await
    .map_err(|e| GelyanError::Internal {
        message: format!("image task failed: {e}"),
    })?
}

/// Copy an encoded image from the import cache to the public media storage under the
/// product's folder. Returns the staged row and every key written (for cleanup).
pub async fn stage_for_product(
    work_dir: &Path,
    sha: &Sha256Digest,
    storage: &dyn MediaStorage,
    product_id: Uuid,
) -> Result<(StagedProductMedia, Vec<String>), GelyanError> {
    let dir = work_dir.join(hex::encode(sha));
    let raw = tokio::fs::read(dir.join("set.json"))
        .await
        .map_err(super::files::io_err)?;
    let set: CachedSet = serde_json::from_slice(&raw).map_err(|e| GelyanError::Internal {
        message: format!("image cache unreadable: {e}"),
    })?;
    let media_id = Uuid::now_v7();
    let storage_key = format!("products/{product_id}/{media_id}.{}", set.main.extension);
    let mut written = Vec::new();
    let result: Result<Vec<StoredMediaVariant>, GelyanError> = async {
        let bytes = tokio::fs::read(dir.join(&set.main.file))
            .await
            .map_err(super::files::io_err)?;
        storage
            .put(&storage_key, bytes, &set.main.mime_type)
            .await?;
        written.push(storage_key.clone());
        let mut stored = Vec::new();
        for (format, v) in &set.variants {
            let key = variant_storage_key(&storage_key, v.width, format);
            let bytes = tokio::fs::read(dir.join(&v.file))
                .await
                .map_err(super::files::io_err)?;
            storage.put(&key, bytes, &v.mime_type).await?;
            written.push(key.clone());
            stored.push(StoredMediaVariant {
                format: format.clone(),
                width: dim(v.width)?,
                height: dim(v.height)?,
                storage_key: key,
            });
        }
        Ok(stored)
    }
    .await;
    match result {
        Ok(variants) => Ok((
            StagedProductMedia {
                media_id,
                storage_key,
                mime_type: set.main.mime_type.clone(),
                width: dim(set.main.width)?,
                height: dim(set.main.height)?,
                variants,
            },
            written,
        )),
        Err(err) => {
            delete_blobs(storage, &written).await;
            Err(err)
        }
    }
}

fn dim(v: u32) -> Result<i32, GelyanError> {
    i32::try_from(v).map_err(|_| GelyanError::Internal {
        message: "image dimension out of range".to_owned(),
    })
}

#[must_use]
pub fn sha256(bytes: &[u8]) -> Sha256Digest {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().into()
}
