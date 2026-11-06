//! Video metadata; decoding is a bounded shared platform service.
use crate::services::media::{MediaKind, ensure_media_metadata, ready_media_file};
use crate::{auth::AuthUser, state::AppState};
use axum::{
    Json, Router,
    extract::{Path as PathParam, State},
    routing::get,
};
use revaro_core::media::MediaProbe;
use std::sync::Arc;
pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/files/{id}/video", get(video_media_info))
}
/// Video metadata uses the same bounded probe and etag-aware cache as audio.
async fn video_media_info(
    State(state): State<Arc<AppState>>,
    _user: AuthUser,
    PathParam(id): PathParam<String>,
) -> Result<Json<MediaProbe>, revaro_core::ApiError> {
    let file = ready_media_file(
        state.clone(),
        id,
        MediaKind::Video,
        "ready video file not found",
    )
    .await?;
    ensure_media_metadata(state, file).await.map(Json)
}
