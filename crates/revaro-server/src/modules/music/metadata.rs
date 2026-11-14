//! Music metadata and optional chapter/subtitle sidecars.
use crate::modules::files::service as file_routes;
use crate::services::media::{MediaKind, ensure_media_metadata, ready_media_file};
use crate::{auth::AuthUser, state::AppState};
use axum::{
    Json, Router,
    extract::{Path as PathParam, State},
    routing::get,
};
use revaro_core::model::File;
use rusqlite::OptionalExtension;
use std::sync::Arc;
pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/files/{id}/audio", get(audio_media_info))
        .route("/files/{id}/audio/stream", get(audio_media_stream))
}
/// `GET /api/files/{id}/audio`.
async fn audio_media_info(
    State(state): State<Arc<AppState>>,
    _user: AuthUser,
    PathParam(id): PathParam<String>,
) -> Result<Json<revaro_core::api::media::AudioMedia>, revaro_core::ApiError> {
    let file = ready_media_file(
        state.clone(),
        id,
        MediaKind::Audio,
        "ready audio file not found",
    )
    .await?;
    let probe = ensure_media_metadata(state.clone(), file.clone())
        .await
        .map_err(|_| revaro_core::ApiError::not_found("audio metadata is not available"))?;
    let has_cover = probe.has_video_stream();
    let duration = probe.duration_seconds();
    let mut chapters = probe
        .chapters
        .into_iter()
        .enumerate()
        .map(|(index, chapter)| revaro_core::media::AudioChapter {
            id: i32::try_from(index + 1).unwrap_or(i32::MAX),
            title: chapter.title,
            start: chapter.start_ms as f64 / 1000.0,
            end: chapter.end_ms as f64 / 1000.0,
        })
        .collect::<Vec<_>>();
    let subtitles = audio_sidecar(&state, &file, ".vtt").await?;
    // Native FLAC CUESHEET/Vorbis chapters retain the source's names and
    // timing. Optional sidecars only supply chapters when the source has none.
    if chapters.is_empty() {
        chapters = audio_sidecar(&state, &file, ".chapters.vtt")
            .await?
            .into_iter()
            .enumerate()
            .map(|(index, cue)| revaro_core::media::AudioChapter {
                id: (index + 1) as i32,
                title: cue.text,
                start: cue.start,
                end: cue.end,
            })
            .collect();
    }
    let stream_url = format!("/api/files/{}/audio/stream", file.id);
    Ok(Json(revaro_core::api::media::AudioMedia {
        duration,
        chapters,
        subtitles,
        cover_url: if has_cover {
            format!("/api/files/{}/thumbnail?v={}", file.id, file.etag)
        } else {
            String::new()
        },
        has_cover,
        stream_url,
    }))
}

/// `GET /api/files/{id}/audio/stream`.
async fn audio_media_stream(
    State(state): State<Arc<AppState>>,
    _user: AuthUser,
    PathParam(id): PathParam<String>,
    headers: axum::http::HeaderMap,
) -> Result<axum::response::Response, revaro_core::ApiError> {
    let file = ready_media_file(
        state.clone(),
        id,
        MediaKind::Audio,
        "ready audio file not found",
    )
    .await?;
    file_routes::serve_file(state, file, true, headers).await
}

/// Sidecars are ordinary library files in the same logical folder. Object keys
/// remain opaque; no paths outside the authenticated object store are read.
async fn audio_sidecar(
    state: &Arc<AppState>,
    file: &File,
    suffix: &str,
) -> Result<Vec<revaro_core::media::VttCue>, revaro_core::ApiError> {
    let stem = file
        .name
        .rsplit_once('.')
        .map_or(file.name.as_str(), |(stem, _)| stem);
    let name = format!("{stem}{suffix}");
    let extended_name = format!("{}{suffix}", file.name);
    let parent = file.parent_id.clone();
    let key = state.db.call_api(move |c| {
        c.query_row(
            "SELECT object_key FROM files WHERE parent_id IS ?1 AND name IN (?2,?3) AND kind='file' AND status='ready' AND deleted_at IS NULL ORDER BY CASE WHEN name=?2 THEN 0 ELSE 1 END,id LIMIT 1",
            rusqlite::params![parent,name,extended_name], |r| r.get::<_, String>(0),
        ).optional().map_err(|error| file_routes::database_error(error.into()))
    }).await?;
    let Some(key) = key else {
        return Ok(Vec::new());
    };
    // Optional invalid, missing or oversized sidecars must not prevent playback.
    let Ok(bytes) = state.store.read(&key, 4 << 20).await else {
        return Ok(Vec::new());
    };
    Ok(std::str::from_utf8(&bytes)
        .map(revaro_core::media::parse_webvtt)
        .unwrap_or_default())
}
