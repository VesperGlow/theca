//! Audio/video progress with transactional ordering and atomic queue writes.
use crate::modules::files::service::database_error;
use crate::services::media::require_media_file;
use crate::{auth::AuthUser, auth_routes::JsonBody, db::DbError, state::AppState};
use axum::{
    Json, Router,
    extract::{FromRequest, Path as PathParam, Request, State},
    routing::get,
};
use revaro_core::{ApiError, Timestamp};
use rusqlite::Connection;
use serde::Deserialize;
use std::sync::Arc;
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct MediaProgressInput {
    position: Option<f64>,
    duration: Option<f64>,
    completed: Option<bool>,
    sync: Option<revaro_core::progress::ProgressWrite>,
    listening: Option<revaro_core::progress::ListeningWrite>,
}

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new().route(
        "/files/{id}/media/progress",
        get(media_progress).put(save_media_progress),
    )
}

pub(crate) fn read_listening_session(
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
/// Milliseconds to whole seconds, the unit the player speaks.
pub(crate) fn progress_response(
    position_ms: i64,
    duration_ms: i64,
    updated_at: Option<Timestamp>,
) -> revaro_core::api::progress::Media {
    revaro_core::api::progress::Media {
        position: position_ms as f64 / 1000.0,
        duration: duration_ms as f64 / 1000.0,
        updated_at,
        ..Default::default()
    }
}

fn read_media_progress(
    connection: &rusqlite::Connection,
    id: &str,
) -> Result<revaro_core::model::MediaProgress, ApiError> {
    use rusqlite::OptionalExtension as _;
    connection
        .query_row(
            "SELECT position_ms,duration_ms,updated_at,revision,writer,sequence,completed \
         FROM media_progress WHERE file_id=?1",
            [id],
            |row| {
                let mut value = progress_response(
                    row.get(0)?,
                    row.get(1)?,
                    Timestamp::parse(&row.get::<_, String>(2)?).ok(),
                );
                value.revision = row.get::<_, i64>(3)? as u64;
                value.writer = row.get(4)?;
                value.sequence = row.get::<_, i64>(5)? as u64;
                value.completed = row.get(6)?;
                Ok(value)
            },
        )
        .optional()
        .map(|value| value.unwrap_or_default())
        .map_err(|error| database_error(DbError::Query(error)))
}

/// `GET /api/files/{id}/media/progress`
async fn media_progress(
    State(state): State<Arc<AppState>>,
    _user: AuthUser,
    PathParam(id): PathParam<String>,
) -> Result<Json<revaro_core::api::progress::Media>, ApiError> {
    state
        .db
        .call_api(move |connection| {
            require_media_file(connection, &id)?;
            read_media_progress(connection, &id)
        })
        .await
        .map(Json)
}

/// `PUT /api/files/{id}/media/progress`
async fn save_media_progress(
    State(state): State<Arc<AppState>>,
    _user: AuthUser,
    PathParam(id): PathParam<String>,
    request: Request,
) -> Result<Json<revaro_core::api::progress::Media>, ApiError> {
    state
        .db
        .call_api({
            let id = id.clone();
            move |connection| require_media_file(connection, &id)
        })
        .await?;
    let JsonBody(input) =
        JsonBody::<Option<MediaProgressInput>>::from_request(request, &state).await?;
    let input = input.unwrap_or_default();
    let position = input.position.unwrap_or_default();
    let duration = input.duration.unwrap_or_default();
    revaro_core::validate::validate_media_progress(position, duration)?;
    if let Some(sync) = &input.sync {
        revaro_core::progress::validate_write(sync)?;
    }
    if let Some(listening) = &input.listening {
        if input.sync.is_none() {
            return Err(ApiError::bad_request("progress sync is required"));
        }
        revaro_core::progress::validate_listening(listening, &id)?;
    }
    let position_ms = (position * 1000.0).round() as i64;
    let duration_ms = (duration * 1000.0).round() as i64;
    state.db.call_api(move |connection| {
        // The comparison and write share a SQLite write transaction. Two
        // devices cannot both acquire the same observed version.
        let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| database_error(DbError::Query(error)))?;
        require_media_file(&tx, &id)?;
        let current = read_media_progress(&tx, &id)?;
        let mut listening_revision = None;
        if let Some(listening) = &input.listening {
            listening_revision = Some(write_listening_session(&tx, listening)?.revision);
        }

        if let Some(sync) = &input.sync {
            use revaro_core::progress::{WriteDecision, decide_write};
            match decide_write(&current, sync) {
                WriteDecision::Duplicate => {
                    let mut current = current;
                    current.listening_revision = listening_revision;
                    tx.commit().map_err(|error| database_error(DbError::Query(error)))?;
                    return Ok(current);
                }
                WriteDecision::Conflict => return Err(ApiError::conflict("playback session was superseded")),
                WriteDecision::Accept => {}
            }
        } else if current.writer.is_some() {
            // Legacy packets have no causal information. Once the new client
            // has adopted a file they cannot erase its versioned progress.
            return Err(ApiError::conflict("versioned playback progress is required"));
        }
        let revision = current.revision.checked_add(1)
            .filter(|value| *value <= i64::MAX as u64)
            .ok_or_else(|| ApiError::conflict("progress revision exhausted"))?;
        let writer = input.sync.as_ref().map(|sync| sync.writer.as_str());
        let sequence = input.sync.as_ref().map_or(0, |sync| sync.sequence);
        let now = Timestamp::now().to_rfc3339();
        tx.execute(
            "INSERT INTO media_progress(file_id,position_ms,duration_ms,updated_at,revision,writer,sequence,completed) \
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT(file_id) DO UPDATE SET \
             position_ms=excluded.position_ms, \
             duration_ms=CASE WHEN excluded.duration_ms>0 THEN excluded.duration_ms ELSE media_progress.duration_ms END, \
             updated_at=excluded.updated_at,revision=excluded.revision,writer=excluded.writer, \
             sequence=excluded.sequence,completed=excluded.completed",
            rusqlite::params![id,position_ms,duration_ms,now,revision as i64,writer,sequence as i64,input.completed.unwrap_or(false)],
        ).map_err(|error| database_error(DbError::Query(error)))?;
        let mut saved = read_media_progress(&tx, &id)?;
        saved.listening_revision = listening_revision;
        tx.commit().map_err(|error| database_error(DbError::Query(error)))?;
        if input.sync.is_none() {
            // Preserve the historical legacy PUT duration echo.
            saved.duration = duration;
        }
        Ok(saved)
    }).await.map(Json)
}
