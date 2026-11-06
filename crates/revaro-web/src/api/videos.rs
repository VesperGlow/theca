//! Typed videos API client; session, transport and errors are shared.
use super::*;

/// Fetch the cached server-side video probe for library duration labels.
pub async fn fetch_video_media(id: &str) -> Result<revaro_core::media::MediaProbe, RequestError> {
    get_json(&format!("/api/files/{id}/video")).await
}
