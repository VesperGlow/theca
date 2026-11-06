//! Typed music API client; session, transport and errors are shared.
use super::*;

/// Fetch the optional chapter and cover metadata for an audio file.
pub async fn fetch_audio_media(id: &str) -> Result<AudioMedia, RequestError> {
    get_json(&format!("/api/files/{id}/audio")).await
}

pub async fn fetch_listening_session()
-> Result<revaro_core::progress::ListeningSession, RequestError> {
    get_json("/api/listening/session").await
}

pub async fn save_listening_session_keepalive(
    write: &revaro_core::progress::ListeningWrite,
) -> Result<revaro_core::progress::ListeningSession, RequestError> {
    put_progress_keepalive("/api/listening/session", write).await
}
