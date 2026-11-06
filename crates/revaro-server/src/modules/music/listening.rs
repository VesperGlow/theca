//! Account-wide listening queue; existing setting key and revisions are preserved.
use crate::modules::files::service::database_error;
use crate::services::{
    media::require_media_file,
    playback::{read_listening_session, write_listening_session},
};
use crate::{auth::AuthUser, auth_routes::JsonBody, db::DbError, state::AppState};
use axum::{Json, Router, extract::State, routing::get};
use revaro_core::ApiError;
use std::sync::Arc;
pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new().route(
        "/listening/session",
        get(listening_session).put(save_listening_session),
    )
}
async fn listening_session(
    State(state): State<Arc<AppState>>,
    _user: AuthUser,
) -> Result<Json<revaro_core::progress::ListeningSession>, ApiError> {
    state
        .db
        .call_api(move |connection| read_listening_session(connection))
        .await
        .map(Json)
}

async fn save_listening_session(
    State(state): State<Arc<AppState>>,
    _user: AuthUser,
    JsonBody(write): JsonBody<revaro_core::progress::ListeningWrite>,
) -> Result<Json<revaro_core::progress::ListeningSession>, ApiError> {
    revaro_core::progress::validate_listening(
        &write,
        write.queue.track.as_deref().unwrap_or_default(),
    )?;
    state
        .db
        .call_api(move |connection| {
            let tx = connection
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(|error| database_error(DbError::Query(error)))?;
            if let Some(track) = &write.queue.track {
                require_media_file(&tx, track)?;
            }
            let saved = write_listening_session(&tx, &write)?;
            tx.commit()
                .map_err(|error| database_error(DbError::Query(error)))?;
            Ok(saved)
        })
        .await
        .map(Json)
}
