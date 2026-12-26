//! Download of the released photo pack: verified, then kept in a local cache.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gelyan_types::GelyanError;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use super::pack::digest_file;
use super::photos::{blocking, io_err, refused};

/// The photo pack this version installs. **The only place to edit when a pack is published**
/// (P1.5d): the address of the GitHub Release asset, then the size and the SHA-256 printed by
/// `gelyan-cli demo pack-photos`.
pub const RELEASED_PHOTO_PACK: Option<PhotoPackSource> = None;

/// Where a pack is, and what it must be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhotoPackSource {
    pub url: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

const OFFLINE_OPTIONS: &str = "Two options need no network: `--without-photos`, and `--photos <directory or archive>` with photos you already have";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest silence of the server during the download.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// The released pack, or a refusal that names the options that work without it.
pub fn released_photo_pack() -> Result<PhotoPackSource, GelyanError> {
    RELEASED_PHOTO_PACK.ok_or_else(|| {
        refused(
            "demo_photo_pack_not_published",
            format!("the photo pack of the demo is not published yet. {OFFLINE_OPTIONS}"),
        )
    })
}

fn failed(reason: impl std::fmt::Display) -> GelyanError {
    GelyanError::Internal {
        message: format!("the photo pack could not be downloaded: {reason}. {OFFLINE_OPTIONS}"),
    }
}

/// Path of the verified pack in `cache_dir`, downloaded first when needed.
pub(super) async fn fetch_pack(
    source: PhotoPackSource,
    cache_dir: &Path,
) -> Result<PathBuf, GelyanError> {
    let target = cache_dir.join(format!("{}.tar.zst", source.sha256));
    if target.is_file() {
        let cached = target.clone();
        let (size, sha256) =
            blocking(move || digest_file(&cached).map_err(|e| io_err("cannot read", &cached, &e)))
                .await?;
        if size == source.size && sha256 == source.sha256 {
            return Ok(target);
        }
        tracing::warn!(path = %target.display(), "the cached photo pack is damaged: downloading it again");
    }
    tokio::fs::create_dir_all(cache_dir)
        .await
        .map_err(|e| io_err("cannot create", cache_dir, &e))?;
    let partial = cache_dir.join(format!(".{}.part", uuid::Uuid::now_v7()));
    let result = async {
        download(source, &partial).await?;
        tokio::fs::rename(&partial, &target)
            .await
            .map_err(|e| io_err("cannot write", &target, &e))
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&partial).await;
    }
    result.map(|()| target)
}

/// HTTPS, or a server of this machine (tests).
fn is_allowed(url: &url::Url) -> bool {
    url.scheme() == "https"
        || (url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "localhost")))
}

async fn download(source: PhotoPackSource, partial: &Path) -> Result<(), GelyanError> {
    let url = url::Url::parse(source.url).map_err(failed)?;
    if !is_allowed(&url) {
        return Err(failed("the address must use HTTPS"));
    }
    let client = reqwest::Client::builder()
        .user_agent("gelyan-cli")
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        // A GitHub Release redirects to its storage.
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() > 5 {
                attempt.error("too many redirections")
            } else if is_allowed(attempt.url()) {
                attempt.follow()
            } else {
                attempt.error("redirected to an address without HTTPS")
            }
        }))
        .build()
        .map_err(failed)?;
    let mut response = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(failed)?;
    let wrong_size = || {
        failed(format!(
            "the file does not have the {} bytes expected",
            source.size
        ))
    };
    if response.content_length().is_some_and(|n| n != source.size) {
        return Err(wrong_size());
    }
    let mut file = tokio::fs::File::create(partial)
        .await
        .map_err(|e| io_err("cannot write", partial, &e))?;
    let mut hasher = Sha256::new();
    let mut received = 0_u64;
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        received += chunk.len() as u64;
        if received > source.size {
            return Err(wrong_size());
        }
        hasher.update(&chunk);
        file.write_all(&chunk)
            .await
            .map_err(|e| io_err("cannot write", partial, &e))?;
    }
    if received != source.size {
        return Err(wrong_size());
    }
    if hex::encode(hasher.finalize()) != source.sha256 {
        return Err(failed("its SHA-256 is not the expected one"));
    }
    file.sync_all()
        .await
        .map_err(|e| io_err("cannot write", partial, &e))
}
