//! Account-wide listening queue; existing setting key and revisions are preserved.
use crate::modules::files::service::database_error;
use crate::services::playback::require_media_file;
use crate::{auth::AuthUser, auth_routes::JsonBody, db::DbError, state::AppState};
use axum::{Json, Router, extract::State, routing::get};
use revaro_core::{ApiError, Timestamp};
use rusqlite::Connection;
use std::sync::Arc;
pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new().route(
        "/listening/session",
        get(listening_session).put(save_listening_session),
    )
}
fn read_listening_session(
    connection: &Connection,
) -> Result<revaro_core::progress::ListeningSession, ApiError> {
    use rusqlite::OptionalExtension as _;
    let raw = connection
        .query_row(
            "SELECT value FROM settings WHERE key='listening_session_v1'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|error| database_error(DbError::Query(error)))?;
    raw.map(|raw| {
        serde_json::from_str(&raw)
            .map_err(|_| ApiError::internal("could not read listening session"))
    })
    .transpose()
    .map(|session| session.unwrap_or_default())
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

pub(crate) fn write_listening_session(
    connection: &Connection,
    write: &revaro_core::progress::ListeningWrite,
) -> Result<revaro_core::progress::ListeningSession, ApiError> {
    use revaro_core::progress::{ListeningSession, WriteDecision, decide_write};
    let current = read_listening_session(connection)?;
    match decide_write(&current.ordering(), &write.sync) {
        WriteDecision::Conflict => {
            return Err(ApiError::conflict("listening session was superseded"));
        }
        WriteDecision::Duplicate => return Ok(current),
        WriteDecision::Accept => {}
    }
    let revision = current
        .revision
        .checked_add(1)
        .filter(|value| *value <= i64::MAX as u64)
        .ok_or_else(|| ApiError::conflict("listening revision exhausted"))?;
    let saved = ListeningSession {
        queue: write.queue.clone(),
        revision,
        writer: Some(write.sync.writer.clone()),
        sequence: write.sync.sequence,
    };
    let raw = serde_json::to_string(&saved)
        .map_err(|_| ApiError::internal("could not save listening session"))?;
    connection
        .execute(
            "INSERT INTO settings(key,value,updated_at) VALUES('listening_session_v1',?1,?2) \
        ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",
            rusqlite::params![raw, Timestamp::now().to_rfc3339()],
        )
        .map_err(|error| database_error(DbError::Query(error)))?;
    Ok(saved)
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
