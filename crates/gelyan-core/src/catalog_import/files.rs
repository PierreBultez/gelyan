//! Private storage of the import files (`product-csv-import.md` §2, §5).
//!
//! Files live under `GELYAN_CATALOG_IMPORT_DIR` (default `var/catalog-imports`), **outside** the public media
//! directory served at `/media/…`: one folder per import, named by its UUID, holding
//! `source.csv`, `images.zip`, `report.jsonl`, `report.csv`, `grouped.json` and a `work/`
//! folder for the images encoded once per import. Paths are always built from the import UUID
//! and fixed names, never from user input. Logs never contain these paths.

use std::path::{Path, PathBuf};

use gelyan_types::GelyanError;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

pub const CSV_FILE: &str = "source.csv";
pub const ZIP_FILE: &str = "images.zip";
pub const REPORT_JSONL_FILE: &str = "report.jsonl";
pub const REPORT_CSV_FILE: &str = "report.csv";
pub const GROUPED_FILE: &str = "grouped.json";
const WORK_DIR: &str = "work";

/// Root folder of the private import files.
#[derive(Debug, Clone)]
pub struct ImportFileStore {
    root: PathBuf,
}

/// Why an upload was refused.
#[derive(Debug)]
pub enum UploadError {
    /// More bytes than allowed (`413 file_too_large`).
    TooLarge,
    Io(GelyanError),
}

impl ImportFileStore {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn import_dir(&self, id: Uuid) -> PathBuf {
        self.root.join(id.to_string())
    }

    #[must_use]
    pub fn file(&self, id: Uuid, name: &str) -> PathBuf {
        self.import_dir(id).join(name)
    }

    #[must_use]
    pub fn work_dir(&self, id: Uuid) -> PathBuf {
        self.import_dir(id).join(WORK_DIR)
    }

    /// Storage key recorded in `catalog_imports` (`{uuid}/{file}`).
    #[must_use]
    pub fn storage_key(id: Uuid, name: &str) -> String {
        format!("{id}/{name}")
    }

    /// Create the folder of a new import (mode 0700 on Unix).
    pub async fn create_import_dir(&self, id: Uuid) -> Result<(), GelyanError> {
        let dir = self.import_dir(id);
        tokio::fs::create_dir_all(&dir).await.map_err(io_err)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = tokio::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).await;
        }
        Ok(())
    }

    /// Start streaming one uploaded file into the import folder.
    pub async fn begin_upload(
        &self,
        id: Uuid,
        name: &'static str,
        limit: u64,
    ) -> Result<UploadWriter, GelyanError> {
        let final_path = self.file(id, name);
        let tmp_path = self.file(id, &format!("{name}.part"));
        let file = tokio::fs::File::create(&tmp_path).await.map_err(io_err)?;
        Ok(UploadWriter {
            file,
            tmp_path,
            final_path,
            written: 0,
            limit,
        })
    }

    /// Import folders last modified before `older_than` (folders named by a UUID only).
    /// Used to find uploads that never got a database row (client gone, crash).
    pub async fn stale_import_dirs(
        &self,
        older_than: std::time::SystemTime,
    ) -> Result<Vec<Uuid>, GelyanError> {
        let mut found = Vec::new();
        let mut entries = match tokio::fs::read_dir(&self.root).await {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(found),
            Err(err) => return Err(io_err(err)),
        };
        while let Some(entry) = entries.next_entry().await.map_err(io_err)? {
            let Some(id) = entry
                .file_name()
                .to_str()
                .and_then(|name| Uuid::parse_str(name).ok())
            else {
                continue;
            };
            let Ok(meta) = entry.metadata().await else {
                continue;
            };
            if meta.is_dir() && meta.modified().is_ok_and(|m| m < older_than) {
                found.push(id);
            }
        }
        Ok(found)
    }

    /// Delete every file of an import (housekeeping, cancelled upload).
    pub async fn delete_import(&self, id: Uuid) -> Result<(), GelyanError> {
        match tokio::fs::remove_dir_all(self.import_dir(id)).await {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(io_err(err)),
        }
    }
}

/// Streams one multipart field to disk with a byte limit; nothing is kept in memory.
pub struct UploadWriter {
    file: tokio::fs::File,
    tmp_path: PathBuf,
    final_path: PathBuf,
    written: u64,
    limit: u64,
}

impl UploadWriter {
    /// Append a chunk, refusing the upload as soon as it exceeds the limit.
    pub async fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), UploadError> {
        let len = chunk.len() as u64;
        if self.written.saturating_add(len) > self.limit {
            return Err(UploadError::TooLarge);
        }
        self.file
            .write_all(chunk)
            .await
            .map_err(|e| UploadError::Io(io_err(e)))?;
        self.written += len;
        Ok(())
    }

    #[must_use]
    pub fn written(&self) -> u64 {
        self.written
    }

    /// Flush, sync and move the file to its final name. Returns the size in bytes.
    pub async fn finish(mut self) -> Result<u64, GelyanError> {
        self.file.flush().await.map_err(io_err)?;
        self.file.sync_all().await.map_err(io_err)?;
        drop(self.file);
        tokio::fs::rename(&self.tmp_path, &self.final_path)
            .await
            .map_err(io_err)?;
        Ok(self.written)
    }

    /// Remove the partial file.
    pub async fn abort(self) {
        drop(self.file);
        let _ = tokio::fs::remove_file(&self.tmp_path).await;
    }
}

pub(crate) fn io_err(err: std::io::Error) -> GelyanError {
    GelyanError::Internal {
        message: format!("import file error: {}", err.kind()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn upload_stops_at_the_limit_and_finishes_atomically() {
        let root = std::env::temp_dir().join(format!("gelyan-import-test-{}", Uuid::now_v7()));
        let store = ImportFileStore::new(&root);
        let id = Uuid::now_v7();
        store.create_import_dir(id).await.unwrap();

        let mut w = store.begin_upload(id, CSV_FILE, 10).await.unwrap();
        w.write_chunk(b"sku,name\n").await.unwrap();
        assert!(matches!(
            w.write_chunk(b"A,B\n").await,
            Err(UploadError::TooLarge)
        ));
        w.abort().await;
        assert!(!store.file(id, CSV_FILE).exists());

        let mut w = store.begin_upload(id, CSV_FILE, 100).await.unwrap();
        w.write_chunk(b"sku\nA\n").await.unwrap();
        assert_eq!(w.finish().await.unwrap(), 6);
        assert_eq!(
            std::fs::read(store.file(id, CSV_FILE)).unwrap(),
            b"sku\nA\n"
        );
        assert_eq!(
            ImportFileStore::storage_key(id, CSV_FILE),
            format!("{id}/source.csv")
        );

        store.delete_import(id).await.unwrap();
        assert!(!store.import_dir(id).exists());
        let _ = std::fs::remove_dir_all(root);
    }
}
