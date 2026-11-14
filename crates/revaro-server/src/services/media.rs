//! Media metadata and thumbnail HTTP endpoints.
//!
//! The handler layer owns file permissions, cache keys and SQLite persistence;
//! [`revaro_media`] only sees an already-open object and performs bounded native
//! decoding.  This keeps FFmpeg away from request-controlled paths and makes a
//! future media engine replacement independent of the HTTP contract.

use std::sync::Arc;

use axum::extract::{Path as PathParam, State};
use axum::response::Response;
use revaro_core::ApiError;
use revaro_core::classify;
use revaro_core::media::MediaProbe;
use revaro_core::model::{File, FileKind, FileStatus};
use revaro_core::{Timestamp, keys};
use revaro_media::{MediaEngine, MediaError};
use rusqlite::{Connection, OptionalExtension};
use tokio_util::sync::CancellationToken;

use crate::auth::extract::AuthUser;
use crate::modules::files::service as file_routes;
use crate::state::AppState;

/// Media rows that may carry a playback position.
///
/// The position is only meaningful for audio and video, and Go refused the
/// endpoints for anything else so a client cannot use this table as arbitrary
/// per-file key/value storage.
pub(crate) fn require_media_file(connection: &Connection, id: &str) -> Result<File, ApiError> {
    let file = file_routes::lookup_file(connection, id)
        .map_err(|error| file_routes::not_found_or(error, "ready media file not found"))?;
    if file.kind != FileKind::File
        || file.status != FileStatus::Ready
        || !(revaro_core::classify::is_audio(&file) || revaro_core::classify::is_video(&file))
    {
        return Err(ApiError::not_found("ready media file not found"));
    }
    Ok(file)
}

pub(crate) fn routes() -> axum::Router<Arc<AppState>> {
    axum::Router::new().route("/files/{id}/thumbnail", axum::routing::get(thumbnail))
}

const MAX_THUMB_BYTES: usize = 512 << 10;
const THUMB_MAX_DIMENSION: u32 = 640;
const MEDIA_PROBE_VERSION: i64 = 2;

#[derive(Debug, Clone)]
struct StoredMetadata {
    probe: MediaProbe,
    source_etag: String,
    version: i64,
}

/// Resolve a ready file for one media operation.
pub(crate) async fn ready_media_file(
    state: Arc<AppState>,
    id: String,
    kind: MediaKind,
    message: &'static str,
) -> Result<File, revaro_core::ApiError> {
    let file = crate::query_cache::file(&state, id)
        .await
        .map_err(|error| not_found_or(error, message))?;
    let valid = file.kind == FileKind::File
        && file.status == FileStatus::Ready
        && match kind {
            MediaKind::Any => true,
            MediaKind::Audio => classify::is_audio(&file),
            MediaKind::Video => classify::is_video(&file),
        };
    if !valid {
        return Err(revaro_core::ApiError::not_found(message));
    }
    Ok(file)
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum MediaKind {
    Any,
    Audio,
    Video,
}

fn not_found_or(error: crate::db::DbError, message: &'static str) -> revaro_core::ApiError {
    if error.is_not_found() {
        revaro_core::ApiError::not_found(message)
    } else {
        file_routes::database_error(error)
    }
}

/// Read the current metadata row without treating stale data as valid.
fn read_metadata(
    connection: &rusqlite::Connection,
    file_id: &str,
) -> rusqlite::Result<Option<StoredMetadata>> {
    connection
        .query_row(
            "SELECT duration_ms,container,video_codec,audio_codec,width,height,bitrate,\
chapters_json,frame_rate,video_profile,video_level,\
source_etag,probe_version FROM media_metadata WHERE file_id = ?1",
            [file_id],
            |row| {
                let chapters_json: String = row.get(7)?;
                Ok(StoredMetadata {
                    probe: MediaProbe {
                        duration_ms: row.get(0)?,
                        container: row.get(1)?,
                        video_codec: row.get(2)?,
                        audio_codec: row.get(3)?,
                        width: row.get(4)?,
                        height: row.get(5)?,
                        bitrate: row.get(6)?,
                        frame_rate: row.get(8)?,
                        video_profile: row.get(9)?,
                        video_level: row.get(10)?,
                        chapters: serde_json::from_str(&chapters_json).unwrap_or_default(),
                    },
                    source_etag: row.get(11)?,
                    version: row.get(12)?,
                })
            },
        )
        .optional()
}

fn metadata_is_fresh(metadata: &StoredMetadata, file: &File) -> bool {
    metadata.source_etag == file.etag && metadata.version == MEDIA_PROBE_VERSION
}

/// Ensure one current metadata row exists, with one probe in flight per file.
pub(crate) async fn ensure_media_metadata(
    state: Arc<AppState>,
    file: File,
) -> Result<MediaProbe, revaro_core::ApiError> {
    let cache_key = format!("{}/{}/{}", file.id, file.etag, MEDIA_PROBE_VERSION);
    if let Some(probe) = state
        .cache
        .get_object::<MediaProbe>(crate::cache::MEDIA_METADATA, &cache_key)
        .map_err(|_| revaro_core::ApiError::internal("could not read media metadata"))?
    {
        return Ok((*probe).clone());
    }
    let _lock = state.media.metadata_lock(&file.id).await;
    if let Some(probe) = state
        .cache
        .get_object::<MediaProbe>(crate::cache::MEDIA_METADATA, &cache_key)
        .map_err(|_| revaro_core::ApiError::internal("could not read media metadata"))?
    {
        return Ok((*probe).clone());
    }
    let file_id = file.id.clone();
    let stored = state
        .db
        .call_api(move |connection| {
            read_metadata(connection, &file_id)
                .map_err(crate::db::DbError::Query)
                .map_err(file_routes::database_error)
        })
        .await?;
    if let Some(metadata) = stored
        && metadata_is_fresh(&metadata, &file)
    {
        cache_media_metadata(&state, &cache_key, &metadata.probe);
        return Ok(metadata.probe);
    }

    let probe = probe_file(&state, &file).await?;
    persist_metadata(&state, &file, &probe).await?;
    cache_media_metadata(&state, &cache_key, &probe);
    Ok(probe)
}

fn cache_media_metadata(state: &AppState, key: &str, probe: &MediaProbe) {
    if let Ok(serialized) = serde_json::to_vec(probe) {
        let size = (serialized.len() as i64)
            .saturating_mul(3)
            .saturating_add(std::mem::size_of::<MediaProbe>() as i64);
        let _ = state.cache.put_object(
            crate::cache::MEDIA_METADATA,
            key,
            Arc::new(probe.clone()),
            size,
            std::time::Duration::ZERO,
        );
    }
}

async fn persist_metadata(
    state: &Arc<AppState>,
    file: &File,
    probe: &MediaProbe,
) -> Result<(), revaro_core::ApiError> {
    let chapters = serde_json::to_string(&probe.chapters)
        .map_err(|_| revaro_core::ApiError::internal("could not serialize media metadata"))?;
    let file_id = file.id.clone();
    let source_etag = file.etag.clone();
    let analyzed_at = Timestamp::now().to_rfc3339();
    let duration_ms = probe.duration_ms;
    let container = probe.container.clone();
    let video_codec = probe.video_codec.clone();
    let audio_codec = probe.audio_codec.clone();
    let width = probe.width;
    let height = probe.height;
    let bitrate = probe.bitrate.max(0);
    let frame_rate = probe.frame_rate.clone();
    let video_profile = probe.video_profile.clone();
    let video_level = probe.video_level;
    state
        .db
        .call_api(move |connection| {
            connection
                .execute(
                    "INSERT INTO media_metadata(file_id,duration_ms,container,video_codec,\
audio_codec,width,height,bitrate,chapters_json,analyzed_at,frame_rate,video_profile,\
video_level,source_etag,probe_version) VALUES \
                    (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15) \
                    ON CONFLICT(file_id) DO UPDATE SET duration_ms=excluded.duration_ms,\
container=excluded.container,video_codec=excluded.video_codec,\
audio_codec=excluded.audio_codec,width=excluded.width,height=excluded.height,\
bitrate=excluded.bitrate,chapters_json=excluded.chapters_json,\
analyzed_at=excluded.analyzed_at,frame_rate=excluded.frame_rate,\
video_profile=excluded.video_profile,video_level=excluded.video_level,\
source_etag=excluded.source_etag,\
probe_version=excluded.probe_version",
                    rusqlite::params![
                        file_id,
                        duration_ms,
                        container,
                        video_codec,
                        audio_codec,
                        width,
                        height,
                        bitrate,
                        chapters,
                        analyzed_at,
                        frame_rate,
                        video_profile,
                        video_level,
                        source_etag,
                        MEDIA_PROBE_VERSION,
                    ],
                )
                .map_err(crate::db::DbError::Query)
                .map_err(file_routes::database_error)
        })
        .await
        .map(|_| ())
}

async fn probe_file(
    state: &Arc<AppState>,
    file: &File,
) -> Result<MediaProbe, revaro_core::ApiError> {
    run_engine(
        state,
        file,
        Arc::clone(&state.media.light_slots),
        |engine, reader, cancel| engine.probe(reader, cancel),
    )
    .await
    .map_err(|error| {
        tracing::warn!(file = %file.id, %error, "media probe failed");
        revaro_core::ApiError::unprocessable("无法读取媒体信息")
    })
}

/// Run a blocking native operation with an owned object handle and a bounded
/// permit. Dropping the request future cancels FFmpeg's interrupt callback.
async fn run_engine<T, F>(
    state: &Arc<AppState>,
    file: &File,
    slots: Arc<tokio::sync::Semaphore>,
    operation: F,
) -> Result<T, MediaError>
where
    T: Send + 'static,
    F: FnOnce(MediaEngine, std::fs::File, CancellationToken) -> Result<T, MediaError>
        + Send
        + 'static,
{
    let object = state
        .store
        .open_object(&file.object_key)
        .await
        .map_err(|error| MediaError::Input(error.to_string()))?;
    let reader = object.file.into_std().await;
    let permit = slots
        .acquire_owned()
        .await
        .map_err(|_| MediaError::Cancelled)?;
    let cancel = CancellationToken::new();
    let guard = CancelOnDrop(cancel.clone());
    let engine = state.media.engine;
    let result = tokio::task::spawn_blocking(move || {
        // Cancellation interrupts native work but does not stop the worker immediately.
        let _permit = permit;
        operation(engine, reader, cancel)
    })
    .await
    .map_err(|error| MediaError::Input(error.to_string()))?;
    drop(guard);
    result
}

struct CancelOnDrop(CancellationToken);

async fn run_background_video<T, F>(
    state: &Arc<AppState>,
    file: &File,
    operation: F,
) -> Result<T, MediaError>
where
    T: Send + 'static,
    F: FnOnce(MediaEngine, std::fs::File, CancellationToken) -> Result<T, MediaError>
        + Send
        + 'static,
{
    // Acquire this first: queued thumbnails cannot reserve the native slot
    // left for foreground probes. Both permits survive request cancellation.
    let background = Arc::clone(&state.media.video_slots)
        .acquire_owned()
        .await
        .map_err(|_| MediaError::Cancelled)?;
    run_engine(
        state,
        file,
        Arc::clone(&state.media.light_slots),
        move |engine, reader, cancel| {
            let _background = background;
            operation(engine, reader, cancel)
        },
    )
    .await
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn thumbnail_key(file: &File) -> String {
    if classify::is_video(file) {
        keys::video_thumbnail_key(&file.object_key)
    } else if classify::is_audio(file) {
        keys::audio_thumbnail_key(&file.object_key)
    } else {
        keys::image_thumbnail_key(&file.object_key)
    }
}

/// `GET /api/files/{id}/thumbnail`.
pub(crate) async fn thumbnail(
    State(state): State<Arc<AppState>>,
    _user: AuthUser,
    PathParam(id): PathParam<String>,
    headers: http::HeaderMap,
) -> Result<Response, revaro_core::ApiError> {
    let file = ready_media_file(state.clone(), id, MediaKind::Any, "ready file not found").await?;
    // A successful probe also caches the absence of embedded artwork. Avoid
    // repeated filesystem misses and thumbnail locks for that stable result.
    if classify::is_audio(&file) {
        let key = format!("{}/{}/{}", file.id, file.etag, MEDIA_PROBE_VERSION);
        if let Ok(Some(probe)) = state
            .cache
            .get_object::<MediaProbe>(crate::cache::MEDIA_METADATA, &key)
            && !probe.has_video_stream()
        {
            return Err(revaro_core::ApiError::not_found(
                "audio cover is unavailable",
            ));
        }
    }
    let typed_key = thumbnail_key(&file);
    if let Some(data) = read_thumbnail(&state, &typed_key).await {
        return data.serve("image/jpeg", headers).await;
    }
    if !classify::is_video(&file) {
        let legacy_key = keys::thumbnail_v2_key(&file.object_key);
        if let Some(data) = read_thumbnail(&state, &legacy_key).await {
            if let Err(error) = state.store.put_immutable(&typed_key, &data.data).await {
                tracing::warn!(%error, "could not migrate legacy thumbnail key");
            }
            let _ = state.cache.put_object(
                crate::cache::MEDIA_THUMBNAIL,
                &typed_key,
                data.clone(),
                data.byte_size(),
                std::time::Duration::ZERO,
            );
            return data.serve("image/jpeg", headers).await;
        }
    }
    if classify::is_audio(&file) {
        let data = generate_audio_thumbnail(&state, &file, &typed_key)
            .await
            .map_err(|error| {
                if !matches!(error, MediaError::NoArtwork) {
                    tracing::warn!(file = %file.id, %error, "audio thumbnail failed");
                }
                revaro_core::ApiError::not_found("audio cover is unavailable")
            })?;
        return thumbnail_response(&state, &typed_key, data, headers).await;
    }
    if classify::is_video(&file) {
        schedule_video_thumbnail(state, file, typed_key);
        return Err(revaro_core::ApiError::not_found(
            "thumbnail is being generated",
        ));
    }
    let data = if classify::is_epub_name(&file.name) {
        let source = crate::modules::books::load_book(state.clone(), &file)
            .await
            .ok()
            .map(|book| book.cover.clone());
        match source {
            Some(source) => crate::modules::images::resize_thumbnail(&state, source).await,
            None => None,
        }
    } else {
        crate::modules::images::generate_thumbnail(&state, &file).await
    };
    let Some(data) = data else {
        return Err(revaro_core::ApiError::not_found("no thumbnail available"));
    };
    if data.len() > MAX_THUMB_BYTES {
        return Err(revaro_core::ApiError::not_found("no thumbnail available"));
    }
    if let Err(error) = state.store.put_immutable(&typed_key, &data).await {
        tracing::warn!(%error, "could not persist generated thumbnail");
    }
    thumbnail_response(&state, &typed_key, data, headers).await
}

async fn read_thumbnail(
    state: &Arc<AppState>,
    key: &str,
) -> Option<Arc<crate::transfer::CachedResource>> {
    if let Some(resource) = state
        .cache
        .get_object(crate::cache::MEDIA_THUMBNAIL, key)
        .ok()
        .flatten()
    {
        return Some(resource);
    }
    match state.store.read(key, MAX_THUMB_BYTES).await {
        Ok(data) if is_jpeg(&data) => {
            let resource = Arc::new(crate::transfer::CachedResource::new(data.into()));
            let _ = state.cache.put_object(
                crate::cache::MEDIA_THUMBNAIL,
                key,
                resource.clone(),
                resource.byte_size(),
                std::time::Duration::ZERO,
            );
            Some(resource)
        }
        _ => None,
    }
}

async fn generate_audio_thumbnail(
    state: &Arc<AppState>,
    file: &File,
    key: &str,
) -> Result<Vec<u8>, MediaError> {
    if let Some(data) = read_thumbnail(state, key).await {
        return Ok(data.data.to_vec());
    }
    let _lock = state.media.thumbnail_lock(key).await;
    if let Some(data) = read_thumbnail(state, key).await {
        return Ok(data.data.to_vec());
    }
    let probe = ensure_media_metadata(state.clone(), file.clone())
        .await
        .map_err(|error| MediaError::Input(error.message))?;
    if !probe.has_video_stream() {
        return Err(MediaError::NoArtwork);
    }
    let data = run_engine(
        state,
        file,
        Arc::clone(&state.media.light_slots),
        |engine, reader, cancel| engine.thumbnail(reader, THUMB_MAX_DIMENSION, true, cancel),
    )
    .await?;
    if data.len() > MAX_THUMB_BYTES || !is_jpeg(&data) {
        return Err(MediaError::InvalidData(
            "audio cover generator returned an invalid JPEG".to_owned(),
        ));
    }
    state
        .store
        .put_immutable(key, &data)
        .await
        .map_err(|error| MediaError::Input(error.to_string()))?;
    Ok(data)
}

fn is_jpeg(data: &[u8]) -> bool {
    data.len() >= 2 && data[..2] == [0xff, 0xd8]
}

async fn thumbnail_response(
    state: &AppState,
    key: &str,
    data: Vec<u8>,
    headers: http::HeaderMap,
) -> Result<Response, revaro_core::ApiError> {
    let resource = Arc::new(crate::transfer::CachedResource::new(data.into()));
    let _ = state.cache.put_object(
        crate::cache::MEDIA_THUMBNAIL,
        key,
        resource.clone(),
        resource.byte_size(),
        std::time::Duration::ZERO,
    );
    resource.serve("image/jpeg", headers).await
}

fn schedule_video_thumbnail(state: Arc<AppState>, file: File, key: String) {
    if !state.media.claim_video_thumbnail(&key) {
        return;
    }
    tokio::spawn(async move {
        let result = async {
            if read_thumbnail(&state, &key).await.is_some() {
                return Ok::<(), MediaError>(());
            }
            let data = run_background_video(&state, &file, |engine, reader, cancel| {
                engine.thumbnail(reader, THUMB_MAX_DIMENSION, false, cancel)
            })
            .await?;
            if data.len() > MAX_THUMB_BYTES || !is_jpeg(&data) {
                return Err(MediaError::InvalidData(
                    "video thumbnail generator returned an invalid JPEG".to_owned(),
                ));
            }
            state
                .store
                .put_immutable(&key, &data)
                .await
                .map_err(|error| MediaError::Input(error.to_string()))?;
            Ok(())
        }
        .await;
        if let Err(error) = result {
            tracing::debug!(file = %file.id, %error, "background video thumbnail failed");
        }
        state.media.release_video_thumbnail(&key);
    });
}

/// If the file is an ALAC audio track, transcode it to FLAC and serve it.
/// Browsers outside of Safari (Chrome, Firefox, Edge) do not natively support ALAC decoding,
/// but FLAC is universally supported, lossless, and supports standard HTTP Range requests.
pub(crate) async fn try_serve_alac_as_flac(
    state: Arc<AppState>,
    file: &File,
    request_headers: http::HeaderMap,
) -> Result<Option<axum::response::Response>, ApiError> {
    let probe = ensure_media_metadata(state.clone(), file.clone())
        .await
        .ok();
    let is_alac = probe
        .as_ref()
        .map(|p| p.audio_codec.eq_ignore_ascii_case("alac"))
        .unwrap_or(false);
    if !is_alac {
        return Ok(None);
    }

    let src_path = match state.store.path_for(&file.object_key) {
        Ok(path) => path,
        Err(_) => return Ok(None),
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

    let flac_file = match tokio::fs::File::open(&flac_path).await {
        Ok(f) => f,
        Err(_) => return Ok(None),
    };
    let meta = match flac_file.metadata().await {
        Ok(m) => m,
        Err(_) => return Ok(None),
    };

    let stem = file
        .name
        .rsplit_once('.')
        .map_or(file.name.as_str(), |(s, _)| s);
    let disposition = format!(
        "inline; filename*=UTF-8''{}",
        file_routes::encode_filename(&format!("{stem}.flac"))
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
    use http::header::CACHE_CONTROL;
    use http::header::{CONTENT_LENGTH, CONTENT_TYPE};
    use std::io::Cursor;

    use axum::body::Body;
    use http::{HeaderMap, Request, StatusCode};
    use http_body_util::BodyExt as _;
    use image::GenericImageView as _;
    use revaro_core::ids::ROOT_ID;
    use tower::ServiceExt as _;

    async fn state() -> Arc<AppState> {
        let root =
            std::env::temp_dir().join(format!("revaro-media-routes-{}", uuid::Uuid::new_v4()));
        let config = crate::config::Config::from_lookup(&|name| match name {
            "APP_BASE_URL" => Some("http://localhost:8080".to_owned()),
            "APP_WEB_DIR" => Some("/nonexistent-web-dir".to_owned()),
            "APP_CACHES_DIR" => Some(root.join("caches").display().to_string()),
            _ => None,
        })
        .expect("test configuration is valid");
        let store = crate::storage::LocalStore::open(root)
            .await
            .expect("object store opens");
        let database = crate::db::Database::open_in_memory().expect("database opens");
        let auth = crate::auth::AuthService::new(database.clone());
        AppState::new(Arc::new(config), database, store, auth)
    }

    async fn authenticate(state: &Arc<AppState>) {
        let hash = crate::auth::token_hash("media-route-session");
        state
            .db
            .call(move |connection| {
                connection
                    .execute(
                        "INSERT OR REPLACE INTO settings(key,value,updated_at) \
                         VALUES('admin_username','admin','2024-01-01T00:00:00Z')",
                        [],
                    )
                    .map_err(crate::db::DbError::Query)?;
                connection
                    .execute(
                        "INSERT OR REPLACE INTO sessions(id,token_hash,created_at,expires_at) \
                         VALUES('media-session',?1,'2024-01-01T00:00:00Z','2999-01-01T00:00:00Z')",
                        [&hash],
                    )
                    .map_err(crate::db::DbError::Query)?;
                Ok(())
            })
            .await
            .expect("session inserts");
    }

    async fn request(
        state: &Arc<AppState>,
        method: &str,
        uri: &str,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        authenticate(state).await;
        let mut builder = Request::builder().method(method).uri(uri).header(
            "cookie",
            format!("{}=media-route-session", crate::auth::SESSION_COOKIE),
        );
        if method != "GET" {
            builder = builder.header("origin", "http://localhost:8080");
        }
        let response = crate::router::build(state.clone())
            .oneshot(builder.body(Body::empty()).expect("request builds"))
            .await
            .expect("request completes");
        let status = response.status();
        let headers = response.headers().clone();
        let body = response
            .into_body()
            .collect()
            .await
            .expect("response body collects")
            .to_bytes()
            .to_vec();
        (status, headers, body)
    }

    async fn request_with_headers(
        state: &Arc<AppState>,
        method: &str,
        uri: &str,
        headers: HeaderMap,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        authenticate(state).await;
        let mut builder = Request::builder().method(method).uri(uri).header(
            "cookie",
            format!("{}=media-route-session", crate::auth::SESSION_COOKIE),
        );
        for (k, v) in headers {
            if let Some(k) = k {
                builder = builder.header(k, v);
            }
        }
        if method != "GET" {
            builder = builder.header("origin", "http://localhost:8080");
        }
        let response = crate::router::build(state.clone())
            .oneshot(builder.body(Body::empty()).expect("request builds"))
            .await
            .expect("request completes");
        let status = response.status();
        let headers = response.headers().clone();
        let body = response
            .into_body()
            .collect()
            .await
            .expect("response body collects")
            .to_bytes()
            .to_vec();
        (status, headers, body)
    }

    async fn insert_ready_file(
        state: &Arc<AppState>,
        id: &str,
        name: &str,
        mime: &str,
        data: &[u8],
    ) {
        let object_key = keys::blob_key(id);
        state
            .store
            .put(&object_key, data)
            .await
            .expect("source object stores");
        let size = i64::try_from(data.len()).expect("fixture fits in sqlite integer");
        let id = id.to_owned();
        let name = name.to_owned();
        let mime = mime.to_owned();
        let etag = format!("etag-{id}");
        let object_key_for_db = object_key;
        state
            .db
            .call(move |connection| {
                connection
                    .execute(
                        "INSERT INTO files(id,parent_id,name,kind,object_key,size,mime_type,etag,status,created_at,updated_at) \
                         VALUES(?1,?2,?3,'file',?4,?5,?6,?7,'ready',?8,?8)",
                        rusqlite::params![
                            id,
                            ROOT_ID,
                            name,
                            object_key_for_db,
                            size,
                            mime,
                            etag,
                            Timestamp::now().to_rfc3339(),
                        ],
                    )
                    .map_err(crate::db::DbError::Query)?;
                Ok(())
            })
            .await
            .expect("file row inserts");
    }

    fn png_fixture() -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(800, 400, image::Rgba([24, 96, 180, 255]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .expect("png encodes");
        bytes
    }

    fn wav_fixture() -> Vec<u8> {
        let sample_rate = 8_000u32;
        let pcm = vec![0u8; sample_rate as usize * 2];
        let data_size = u32::try_from(pcm.len()).expect("fixture fits in wav");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_size).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_size.to_le_bytes());
        bytes.extend_from_slice(&pcm);
        bytes
    }

    #[tokio::test]
    async fn cancelling_native_work_keeps_its_slot_until_the_worker_exits() {
        let state = state().await;
        insert_ready_file(
            &state,
            "cancel-worker",
            "tone.wav",
            "audio/wav",
            &wav_fixture(),
        )
        .await;
        let file = state
            .db
            .call(|connection| file_routes::lookup_file(connection, "cancel-worker"))
            .await
            .unwrap();
        let slots = Arc::new(tokio::sync::Semaphore::new(1));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let request_slots = Arc::clone(&slots);
        let request = tokio::spawn(async move {
            run_engine(&state, &file, request_slots, move |_, _, cancel| {
                let _ = started_tx.send(cancel);
                // A native decoder can take time to observe its interrupt callback.
                let _ = release_rx.recv();
                Ok(())
            })
            .await
        });
        let cancel = started_rx.await.unwrap();
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());
        assert!(cancel.is_cancelled(), "the native interrupt fires promptly");
        assert_eq!(slots.available_permits(), 0);
        assert!(slots.try_acquire().is_err(), "replacement work must wait");
        release_tx.send(()).unwrap();
        let recovered = tokio::time::timeout(std::time::Duration::from_secs(2), slots.acquire())
            .await
            .expect("the worker releases its slot on exit")
            .unwrap();
        drop(recovered);
        assert_eq!(slots.available_permits(), 1);
    }

    #[tokio::test]
    async fn queued_video_thumbnails_leave_native_capacity_for_foreground_probes() {
        let state = state().await;
        insert_ready_file(
            &state,
            "background-worker",
            "source.wav",
            "audio/wav",
            &wav_fixture(),
        )
        .await;
        let file = state
            .db
            .call(|c| file_routes::lookup_file(c, "background-worker"))
            .await
            .unwrap();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let active_state = Arc::clone(&state);
        let active_file = file.clone();
        let active = tokio::spawn(async move {
            run_background_video(&active_state, &active_file, move |_, _, _| {
                let _ = started_tx.send(());
                let _ = release_rx.recv();
                Ok(())
            })
            .await
        });
        started_rx.await.unwrap();
        let queued_state = Arc::clone(&state);
        let queued_file = file.clone();
        let (queued_started_tx, mut queued_started_rx) = tokio::sync::oneshot::channel();
        let queued = tokio::spawn(async move {
            run_background_video(&queued_state, &queued_file, move |_, _, _| {
                let _ = queued_started_tx.send(());
                Ok(())
            })
            .await
        });
        let foreground = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            run_engine(
                &state,
                &file,
                Arc::clone(&state.media.light_slots),
                |_, _, _| Ok(()),
            ),
        )
        .await;
        assert_eq!(
            queued_started_rx.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        );
        queued.abort();
        let _ = queued.await;
        release_tx.send(()).unwrap();
        active.await.unwrap().unwrap();
        foreground
            .expect("background thumbnails must not occupy every native worker")
            .unwrap();
        assert_eq!(state.media.light_slots.available_permits(), 2);
        assert_eq!(state.media.video_slots.available_permits(), 1);
    }

    #[tokio::test]
    async fn image_thumbnail_route_generates_and_reuses_a_persistent_jpeg() {
        let state = state().await;
        let source = png_fixture();
        insert_ready_file(&state, "image-1", "photo.png", "image/png", &source).await;

        let (status, headers, first) = request(&state, "GET", "/api/files/image-1/thumbnail").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers.get(CONTENT_TYPE).unwrap(), "image/jpeg");
        assert_eq!(headers.get(CACHE_CONTROL).unwrap(), "private, no-cache");
        assert_eq!(
            headers.get(CONTENT_LENGTH).unwrap().to_str().unwrap(),
            first.len().to_string()
        );
        let decoded = image::load_from_memory(&first).expect("thumbnail is a jpeg");
        assert_eq!(decoded.dimensions(), (640, 320));

        let key = keys::image_thumbnail_key("blobs/image-1");
        assert!(state.store.head(&key).await.is_ok());
        state
            .store
            .delete("blobs/image-1")
            .await
            .expect("source deletion succeeds");
        let (status, _, second) = request(&state, "GET", "/api/files/image-1/thumbnail").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            second, first,
            "the immutable thumbnail is served from cache or storage"
        );
        let stats = state.cache.stats();
        assert_eq!(
            stats.classes[crate::cache::MEDIA_THUMBNAIL].memory_entries,
            1
        );
        assert!(stats.classes[crate::cache::MEDIA_THUMBNAIL].hits >= 1);
        let cached = read_thumbnail(&state, &key).await.unwrap();
        let mut conditional = HeaderMap::new();
        conditional.insert(
            http::header::IF_NONE_MATCH,
            headers[http::header::ETAG].clone(),
        );
        assert_eq!(
            cached
                .serve("image/jpeg", conditional)
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_MODIFIED
        );
        let mut range = HeaderMap::new();
        range.insert(http::header::RANGE, "bytes=0-9".parse().unwrap());
        let response = cached.serve("image/jpeg", range).await.unwrap();
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            response
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .as_ref(),
            &first[..10]
        );
    }

    #[tokio::test]
    async fn audio_route_probes_a_real_object_and_persists_metadata() {
        let state = state().await;
        insert_ready_file(&state, "audio-1", "tone.wav", "audio/wav", &wav_fixture()).await;

        let (status, _, body) = request(&state, "GET", "/api/files/audio-1/audio").await;
        assert_eq!(status, StatusCode::OK);
        let audio: serde_json::Value = serde_json::from_slice(&body).expect("audio json");
        assert_eq!(audio["duration"], 1.0);
        assert_eq!(audio["has_cover"], false);
        assert_eq!(audio["chapters"], serde_json::json!([]));

        let persisted = state
            .db
            .call(|connection| {
                connection
                    .query_row(
                        "SELECT probe_version,source_etag,audio_codec FROM media_metadata WHERE file_id='audio-1'",
                        [],
                        |row| {
                            Ok((
                                row.get::<_, i64>(0)?,
                                row.get::<_, String>(1)?,
                                row.get::<_, String>(2)?,
                            ))
                        },
                    )
                    .map_err(crate::db::DbError::Query)
            })
            .await
            .expect("metadata query succeeds");
        assert_eq!(persisted.0, MEDIA_PROBE_VERSION);
        assert_eq!(persisted.1, "etag-audio-1");
        assert_eq!(persisted.2, "pcm_s16le");
    }

    #[tokio::test]
    async fn flac_png_cover_is_generated_without_cached_metadata_and_survives_a_cache_hit() {
        let state = state().await;
        insert_ready_file(
            &state,
            "flac-cover",
            "cover.flac",
            "audio/flac",
            include_bytes!("../../../revaro-media/tests/fixtures/preview-cover.flac"),
        )
        .await;

        let (status, headers, first) =
            request(&state, "GET", "/api/files/flac-cover/thumbnail").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers.get(CONTENT_TYPE).unwrap(), "image/jpeg");
        let decoded = image::load_from_memory(&first).expect("embedded PNG becomes a JPEG");
        assert_eq!(decoded.dimensions(), (640, 320));

        let (status, _, body) = request(&state, "GET", "/api/files/flac-cover/audio").await;
        assert_eq!(status, StatusCode::OK);
        let media: revaro_core::media::AudioMedia = serde_json::from_slice(&body).unwrap();
        assert!(media.has_cover);
        assert_eq!(
            media.cover_url,
            "/api/files/flac-cover/thumbnail?v=etag-flac-cover"
        );
        assert_eq!(media.chapters.len(), 6);

        let key = keys::audio_thumbnail_key("blobs/flac-cover");
        assert!(state.store.head(&key).await.is_ok());
        state.store.delete("blobs/flac-cover").await.unwrap();
        let (status, _, second) = request(&state, "GET", &media.cover_url).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(second, first, "the cover is persisted and reused");
    }

    #[tokio::test]
    async fn native_flac_chapters_survive_external_sidecars_and_metadata_caching() {
        let state = state().await;
        insert_ready_file(
            &state,
            "native-flac",
            "01.flac",
            "audio/flac",
            include_bytes!("../../tests/fixtures/preview-chapters.flac"),
        )
        .await;
        insert_ready_file(
            &state,
            "captions",
            "01.vtt",
            "text/vtt",
            b"WEBVTT\n\n00:01.000 --> 00:04.000\nCaption\n",
        )
        .await;
        insert_ready_file(
            &state,
            "synthetic-chapters",
            "01.chapters.vtt",
            "text/vtt",
            b"WEBVTT\n\n00:00.000 --> 00:30.000\nSynthetic chapter\n",
        )
        .await;
        for _ in 0..2 {
            let (status, _, bytes) = request(&state, "GET", "/api/files/native-flac/audio").await;
            assert_eq!(status, StatusCode::OK);
            let media: revaro_core::media::AudioMedia = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(media.duration, 30.0);
            assert_eq!(media.subtitles[0].text, "Caption");
            assert_eq!(media.chapters.len(), 6);
            for (index, chapter) in media.chapters.iter().enumerate() {
                assert_eq!(chapter.title, format!("Chapter {}", index + 1));
                assert_eq!(chapter.start, index as f64 * 5.0);
                assert_eq!(chapter.end, (index + 1) as f64 * 5.0);
            }
        }
    }

    #[tokio::test]
    async fn audio_sidecars_follow_folder_name_and_live_file_state() {
        let state = state().await;
        insert_ready_file(&state, "audio", "01.wav", "audio/wav", &wav_fixture()).await;
        insert_ready_file(
            &state,
            "captions",
            "01.vtt",
            "text/vtt",
            b"WEBVTT\n\n00:00.100 --> 00:00.900\nCaption\n",
        )
        .await;
        insert_ready_file(
            &state,
            "chapters",
            "01.chapters.vtt",
            "text/vtt",
            b"WEBVTT\n\n00:00.000 --> 00:00.500\nIntro\n\n00:00.500 --> 00:01.000\nOutro\n",
        )
        .await;
        let (status, _, bytes) = request(&state, "GET", "/api/files/audio/audio").await;
        assert_eq!(status, StatusCode::OK);
        let media: revaro_core::media::AudioMedia = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(media.subtitles.len(), 1);
        assert_eq!(media.subtitles[0].text, "Caption");
        assert_eq!(media.chapters.len(), 2);
        assert_eq!(media.chapters[1].start, 0.5);
        // Live sidecars are re-read even when the audio's probe is cached.
        state
            .store
            .put(
                &keys::blob_key("captions"),
                b"WEBVTT\n\n00:00.100 --> 00:00.900\nUpdated\n",
            )
            .await
            .unwrap();
        let (_, _, bytes) = request(&state, "GET", "/api/files/audio/audio").await;
        let media: revaro_core::media::AudioMedia = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(media.subtitles[0].text, "Updated");
        state.db.call(|c| {
            c.execute("INSERT INTO files(id,parent_id,name,kind,status,created_at,updated_at) VALUES('folder',?1,'Other','directory','ready','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')", [ROOT_ID])?;
            c.execute("UPDATE files SET parent_id='folder' WHERE id='captions'", [])?;
            c.execute("UPDATE files SET deleted_at='2026-01-01T00:00:00Z' WHERE id='chapters'", [])?;
            Ok(())
        }).await.unwrap();
        let (_, _, bytes) = request(&state, "GET", "/api/files/audio/audio").await;
        let media: revaro_core::media::AudioMedia = serde_json::from_slice(&bytes).unwrap();
        assert!(media.subtitles.is_empty());
        assert!(media.chapters.is_empty());
        insert_ready_file(
            &state,
            "extended-captions",
            "01.wav.vtt",
            "text/vtt",
            b"WEBVTT\n\n00:00.100 --> 00:00.900\nOriginal subtitle\n",
        )
        .await;
        insert_ready_file(
            &state,
            "extended-chapters",
            "01.wav.chapters.vtt",
            "text/vtt",
            b"WEBVTT\n\n00:00.000 --> 00:01.000\nOriginal chapter\n",
        )
        .await;
        let (_, _, bytes) = request(&state, "GET", "/api/files/audio/audio").await;
        let media: revaro_core::media::AudioMedia = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(media.subtitles[0].text, "Original subtitle");
        assert_eq!(media.chapters[0].title, "Original chapter");
        state
            .db
            .call(|c| {
                c.execute(
                    "UPDATE files SET parent_id=?1 WHERE id='captions'",
                    [ROOT_ID],
                )?;
                c.execute("UPDATE files SET deleted_at=NULL WHERE id='chapters'", [])?;
                Ok(())
            })
            .await
            .unwrap();
        let (_, _, bytes) = request(&state, "GET", "/api/files/audio/audio").await;
        let media: revaro_core::media::AudioMedia = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(media.subtitles[0].text, "Updated");
        assert_eq!(media.chapters[0].title, "Intro");
    }

    fn alac_fixture() -> Vec<u8> {
        let temp_dir = std::env::temp_dir();
        let out_path = temp_dir.join(format!("fixture-{}.m4a", crate::ids::new_id()));
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=1",
                "-c:a",
                "alac",
            ])
            .arg(&out_path)
            .status();
        if let Ok(s) = status
            && s.success()
        {
            let data = std::fs::read(&out_path).unwrap_or_default();
            let _ = std::fs::remove_file(&out_path);
            data
        } else {
            Vec::new()
        }
    }

    #[tokio::test]
    async fn alac_playback_transcodes_to_flac_and_supports_stream_route() {
        let fixture = alac_fixture();
        if fixture.is_empty() {
            return;
        }
        let state = state().await;
        insert_ready_file(
            &state,
            "track-alac",
            "test_track.m4a",
            "audio/mp4",
            &fixture,
        )
        .await;

        let (status, _, body) = request(&state, "GET", "/api/files/track-alac/audio").await;
        assert_eq!(status, StatusCode::OK);
        let media: revaro_core::media::AudioMedia = serde_json::from_slice(&body).unwrap();
        assert_eq!(media.stream_url, "/api/files/track-alac/audio/stream");

        let (status, headers, stream_bytes) =
            request(&state, "GET", "/api/files/track-alac/audio/stream").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers.get(http::header::CONTENT_TYPE).unwrap(),
            "audio/flac"
        );
        assert!(stream_bytes.len() >= 4);
        assert_eq!(&stream_bytes[..4], b"fLaC");

        let mut range_headers = HeaderMap::new();
        range_headers.insert(http::header::RANGE, "bytes=0-3".parse().unwrap());
        let (status, headers, range_bytes) = request_with_headers(
            &state,
            "GET",
            "/api/files/track-alac/preview",
            range_headers,
        )
        .await;
        assert_eq!(status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            headers.get(http::header::CONTENT_TYPE).unwrap(),
            "audio/flac"
        );
        assert_eq!(&range_bytes[..4], b"fLaC");

        let (status, headers, dl_bytes) =
            request(&state, "GET", "/api/files/track-alac/download").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers.get(http::header::CONTENT_TYPE).unwrap(),
            "audio/mp4"
        );
        assert_eq!(dl_bytes.len(), fixture.len());
        assert_eq!(dl_bytes, fixture);
    }
}
