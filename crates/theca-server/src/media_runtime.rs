//! Process-wide coordination for native media work.
//!
//! FFmpeg is deliberately kept behind a small amount of scheduling state. A
//! request can ask for metadata and a thumbnail at the same time;
//! bounded permits keep those blocking operations from consuming every worker
//! thread, while keyed locks make one source produce one durable result.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use rusqlite::OptionalExtension as _;
use theca_core::ApiError;
use theca_core::model::File;
use theca_media::MediaEngine;
use tokio_util::sync::CancellationToken;

use crate::state::AppState;

const MAX_VIDEO_THUMBNAIL_JOBS: usize = 8;

/// Runtime state shared by media routes and their short-lived background jobs.
#[derive(Debug)]
pub struct MediaRuntime {
    /// The native FFmpeg/image engine.
    pub engine: MediaEngine,
    /// Maximum simultaneous probe/video operations.
    pub light_slots: Arc<tokio::sync::Semaphore>,
    /// Maximum simultaneous still-image/EPUB thumbnail decodes.
    pub image_slots: Arc<tokio::sync::Semaphore>,
    /// Background video decoding may use only one of the two native slots.
    pub video_slots: Arc<tokio::sync::Semaphore>,
    metadata_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    thumbnail_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    audio_transcode_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    video_thumbnail_jobs: Mutex<HashSet<String>>,
}

impl MediaRuntime {
    /// Create the bounded media runtime used by a server process.
    #[must_use]
    pub fn new() -> Self {
        Self {
            engine: MediaEngine,
            light_slots: Arc::new(tokio::sync::Semaphore::new(2)),
            image_slots: Arc::new(tokio::sync::Semaphore::new(2)),
            video_slots: Arc::new(tokio::sync::Semaphore::new(1)),
            metadata_locks: Mutex::new(HashMap::new()),
            thumbnail_locks: Mutex::new(HashMap::new()),
            audio_transcode_locks: Mutex::new(HashMap::new()),
            video_thumbnail_jobs: Mutex::new(HashSet::new()),
        }
    }

    /// Serialize probes for one file id and source version.
    pub async fn metadata_lock(&self, key: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = self.lock_for(key, &self.metadata_locks);
        lock.lock_owned().await
    }

    /// Serialize one derived thumbnail or cover build.
    pub async fn thumbnail_lock(&self, key: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = self.lock_for(key, &self.thumbnail_locks);
        lock.lock_owned().await
    }

    /// Serialize on-demand audio transcode for one file id and source version.
    pub async fn audio_transcode_lock(&self, key: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = self.lock_for(key, &self.audio_transcode_locks);
        lock.lock_owned().await
    }

    /// Claim a video thumbnail job. Returns false when an equivalent job is
    /// already queued/running, or the bounded background queue is full.
    pub fn claim_video_thumbnail(&self, key: &str) -> bool {
        let mut jobs = self
            .video_thumbnail_jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        jobs.len() < MAX_VIDEO_THUMBNAIL_JOBS && jobs.insert(key.to_owned())
    }

    /// Release a video thumbnail job after it has settled.
    pub fn release_video_thumbnail(&self, key: &str) {
        self.video_thumbnail_jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(key);
    }

    fn lock_for(
        &self,
        key: &str,
        locks: &Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    ) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = locks.lock().unwrap_or_else(PoisonError::into_inner);
        // The map owns one reference. Active guards and waiters own the others,
        // so idle entries can be discarded without disturbing in-flight work.
        locks.retain(|_, lock| Arc::strong_count(lock) > 1);
        locks
            .entry(key.to_owned())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }
}

impl Default for MediaRuntime {
    fn default() -> Self {
        Self::new()
    }
}

struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

async fn is_alac_audio(state: &Arc<AppState>, file: &File) -> bool {
    let file_id = file.id.clone();
    let etag = file.etag.clone();
    let cached = state
        .db
        .call(move |connection| {
            connection
                .query_row(
                    "SELECT audio_codec FROM media_metadata WHERE file_id = ?1 AND source_etag = ?2",
                    [&file_id, &etag],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(crate::db::DbError::Query)
        })
        .await
        .ok()
        .flatten();
    if let Some(codec) = cached {
        return codec.eq_ignore_ascii_case("alac");
    }

    let Ok(object) = state.store.open_object(&file.object_key).await else {
        return false;
    };
    let reader = object.file.into_std().await;
    let Ok(permit) = Arc::clone(&state.media.light_slots).acquire_owned().await else {
        return false;
    };
    let cancel = CancellationToken::new();
    let guard = CancelOnDrop(cancel.clone());
    let engine = state.media.engine;
    let probe = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        engine.probe(reader, cancel)
    })
    .await
    .ok()
    .and_then(Result::ok);
    drop(guard);
    probe
        .as_ref()
        .is_some_and(|p| p.audio_codec.eq_ignore_ascii_case("alac"))
}

fn encode_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for byte in name.as_bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
        if unreserved {
            out.push(char::from(*byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// If the file is an ALAC audio track, transcode it to FLAC and serve it.
/// Browsers outside of Safari (Chrome, Firefox, Edge) do not natively support ALAC decoding,
/// but FLAC is universally supported, lossless, and supports standard HTTP Range requests.
pub(crate) async fn try_serve_alac_as_flac(
    state: Arc<AppState>,
    file: &File,
    request_headers: http::HeaderMap,
) -> Result<Option<axum::response::Response>, ApiError> {
    if !is_alac_audio(&state, file).await {
        return Ok(None);
    }

    let Ok(src_path) = state.store.path_for(&file.object_key) else {
        return Ok(None);
    };

    let cache_dir = state.store.root().join("cache").join("alac_flac");
    if let Err(err) = tokio::fs::create_dir_all(&cache_dir).await {
        tracing::warn!(%err, "failed to create alac cache dir");
        return Ok(None);
    }
    let flac_path = cache_dir.join(format!("{}_{}.flac", file.id, file.etag));

    let lock_key = format!("{}_{}", file.id, file.etag);
    let _guard = state.media.audio_transcode_lock(&lock_key).await;

    if tokio::fs::metadata(&flac_path).await.is_err() {
        let temp_path = flac_path.with_extension(format!("tmp.{}", crate::ids::new_id()));
        let temp_path_clone = temp_path.clone();
        let src_path_clone = src_path.clone();
        let success = tokio::task::spawn_blocking(move || {
            let res = std::process::Command::new("ffmpeg")
                .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
                .arg(&src_path_clone)
                .args(["-map", "0:a:0", "-c:a", "flac", "-f", "flac"])
                .arg(&temp_path_clone)
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if !res {
                let _ = std::fs::remove_file(&temp_path_clone);
            }
            res
        })
        .await
        .unwrap_or(false);

        if success {
            if let Err(err) = tokio::fs::rename(&temp_path, &flac_path).await {
                tracing::warn!(%err, "failed to rename temp flac");
                let _ = tokio::fs::remove_file(&temp_path).await;
                return Ok(None);
            }
        } else {
            let _ = tokio::fs::remove_file(&temp_path).await;
            return Ok(None);
        }
    }

    let Ok(flac_file) = tokio::fs::File::open(&flac_path).await else {
        return Ok(None);
    };
    let Ok(meta) = flac_file.metadata().await else {
        return Ok(None);
    };

    let stem = file
        .name
        .rsplit_once('.')
        .map_or(file.name.as_str(), |(s, _)| s);
    let disposition = format!(
        "inline; filename*=UTF-8''{}",
        encode_filename(&format!("{stem}.flac"))
    );
    let validator = format!("alac-flac-{}", file.etag);

    let response = crate::transfer::serve_reader(
        Box::new(flac_file),
        meta.len(),
        &validator,
        "audio/flac",
        &disposition,
        request_headers,
    )
    .await?;

    Ok(Some(response))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_thumbnail_admission_is_bounded_and_recovers_after_completion() {
        let runtime = MediaRuntime::new();
        for index in 0..MAX_VIDEO_THUMBNAIL_JOBS {
            assert!(runtime.claim_video_thumbnail(&format!("video-{index}")));
        }
        for index in 0..1000 {
            assert!(!runtime.claim_video_thumbnail(&format!("overflow-{index}")));
        }
        assert_eq!(
            runtime.video_thumbnail_jobs.lock().unwrap().len(),
            MAX_VIDEO_THUMBNAIL_JOBS
        );
        runtime.release_video_thumbnail("video-0");
        assert!(runtime.claim_video_thumbnail("next-video"));
        assert!(!runtime.claim_video_thumbnail("next-video"));
    }

    #[tokio::test]
    async fn media_locks_prune_idle_keys_and_keep_jobs_deduplicated() {
        let runtime = MediaRuntime::new();
        {
            let _guard = runtime.metadata_lock("first").await;
            assert_eq!(runtime.metadata_locks.lock().unwrap().len(), 1);
        }
        let _guard = runtime.metadata_lock("second").await;
        assert_eq!(runtime.metadata_locks.lock().unwrap().len(), 1);
        assert!(runtime.claim_video_thumbnail("video"));
        assert!(!runtime.claim_video_thumbnail("video"));
        runtime.release_video_thumbnail("video");
        assert!(runtime.claim_video_thumbnail("video"));
    }
}
