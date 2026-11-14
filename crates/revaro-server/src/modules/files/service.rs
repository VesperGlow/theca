//! File metadata and byte-delivery contract used by other modules.
//! Object paths remain opaque; ready/live/trashed lookup semantics stay explicit.
use crate::{db::DbError, state::AppState, storage::StorageError};
use revaro_core::{
    ApiError, Timestamp,
    model::{File, FileKind, FileStatus},
};
use rusqlite::Row;
use std::sync::Arc;

/// The canonical `files` column list.
///
/// `object_key` is coalesced because the column is nullable for directories but
/// the model stores it as a plain `String`; the rest are read as nullable and
/// defaulted, matching the Go scanner.
pub(crate) const FILE_COLUMNS: &str = "id,parent_id,name,kind,COALESCE(object_key,''),size,mime_type,etag,\
content_hash,hash_algorithm,status,created_at,updated_at,deleted_at,restore_parent_id";

/// Decode one `files` row selected with [`FILE_COLUMNS`].
///
/// A column that holds an unknown enum spelling or an unparseable timestamp is
/// surfaced as a decode error rather than silently defaulted: that would mean
/// the database was written by something other than this product, and quietly
/// reporting `ready` for a corrupt row is worse than failing the request.
pub fn scan_file(row: &Row<'_>) -> rusqlite::Result<File> {
    Ok(File {
        id: row.get(0)?,
        parent_id: row.get(1)?,
        name: row.get(2)?,
        kind: enum_column(row, 3, "kind")?,
        object_key: row.get(4)?,
        size: row.get(5)?,
        mime_type: row.get::<_, Option<String>>(6)?.unwrap_or_default(),
        etag: row.get::<_, Option<String>>(7)?.unwrap_or_default(),
        content_hash: row.get::<_, Option<String>>(8)?.unwrap_or_default(),
        hash_algorithm: row.get::<_, Option<String>>(9)?.unwrap_or_default(),
        status: enum_column(row, 10, "status")?,
        created_at: timestamp_column(row, 11)?,
        updated_at: timestamp_column(row, 12)?,
        deleted_at: optional_timestamp_column(row, 13)?,
        restore_parent_id: row.get(14)?,
        has_cover: false,
    })
}

fn enum_column<T: std::str::FromStr>(
    row: &Row<'_>,
    index: usize,
    column: &str,
) -> rusqlite::Result<T> {
    let raw: String = row.get(index)?;
    raw.parse().map_err(|_| {
        rusqlite::Error::InvalidColumnType(
            index,
            format!("{column}={raw:?}"),
            rusqlite::types::Type::Text,
        )
    })
}

fn timestamp_column(row: &Row<'_>, index: usize) -> rusqlite::Result<Timestamp> {
    let raw: String = row.get(index)?;
    Timestamp::parse(&raw).map_err(|_| {
        rusqlite::Error::InvalidColumnType(index, raw.clone(), rusqlite::types::Type::Text)
    })
}

fn optional_timestamp_column(row: &Row<'_>, index: usize) -> rusqlite::Result<Option<Timestamp>> {
    match row.get::<_, Option<String>>(index)? {
        None => Ok(None),
        Some(raw) if raw.is_empty() => Ok(None),
        Some(raw) => Timestamp::parse(&raw).map(Some).map_err(|_| {
            rusqlite::Error::InvalidColumnType(index, raw.clone(), rusqlite::types::Type::Text)
        }),
    }
}

/// A live (non-deleted) file by id.
pub(crate) fn lookup_file(connection: &rusqlite::Connection, id: &str) -> Result<File, DbError> {
    connection
        .query_row(
            &format!("SELECT {FILE_COLUMNS} FROM files WHERE id = ?1 AND deleted_at IS NULL"),
            [id],
            scan_file,
        )
        .map_err(DbError::Query)
}

/// A file by id, including soft-deleted rows.
///
/// Content delivery deliberately resolves trashed rows: an item stays readable
/// until it is restored or purged, which is what Go's `readableFile` did.
pub(crate) fn lookup_file_any(
    connection: &rusqlite::Connection,
    id: &str,
) -> Result<File, DbError> {
    connection
        .query_row(
            &format!("SELECT {FILE_COLUMNS} FROM files WHERE id = ?1"),
            [id],
            scan_file,
        )
        .map_err(DbError::Query)
}

/// Percent-encode a filename for the RFC 5987 `filename*` parameter.
///
/// Only unreserved characters survive literally; everything else (spaces
/// included) becomes `%XX`, which is what makes non-ASCII names work without an
/// ambiguous header.
pub(crate) fn encode_filename(name: &str) -> String {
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

/// `GET /api/files/{id}/download` and `GET /api/files/{id}/preview`.
///
/// Implements the subset of `http.ServeContent` the product relies on: a strong
/// `ETag`, `Accept-Ranges`, single-range `206` responses and `416` for an
/// unsatisfiable range. `If-Range` is honoured so a client resuming a download
/// after the file changed re-fetches it whole instead of stitching two versions
/// together — getting that wrong corrupts resumed downloads silently.
pub(crate) async fn serve_file(
    state: Arc<AppState>,
    file: File,
    inline: bool,
    request_headers: http::HeaderMap,
) -> Result<axum::response::Response, ApiError> {
    if inline && !revaro_core::classify::is_previewable(&file) {
        return Err(ApiError::unsupported_media_type(
            "preview is not available for this file type",
        ));
    }

    if inline
        && revaro_core::classify::is_audio(&file)
        && let Ok(Some(resp)) = crate::services::media::try_serve_alac_as_flac(
            state.clone(),
            &file,
            request_headers.clone(),
        )
        .await
    {
        return Ok(resp);
    }

    let mime =
        revaro_core::classify::safe_delivery_mime(&revaro_core::classify::response_mime(&file));
    // An active web format is delivered as opaque bytes, so it must not be
    // rendered inline even when the caller asked for a preview.
    let inline = inline && mime != "application/octet-stream";
    let object = state
        .files
        .open(&file.object_key)
        .await
        .map_err(|error| match error {
            StorageError::NotFound => ApiError::not_found("ready file not found"),
            other => {
                tracing::error!(%other, "object read failed");
                ApiError::new(502, "object storage read failed")
            }
        })?;
    let disposition = if inline { "inline" } else { "attachment" };
    let disposition = format!(
        "{disposition}; filename*=UTF-8''{}",
        encode_filename(&file.name)
    );
    crate::transfer::serve_reader(
        object.reader,
        object.size,
        &object.etag,
        &mime,
        &disposition,
        request_headers,
    )
    .await
}

/// Resolve a live, ready file by id.
pub(crate) async fn ready_file(
    state: Arc<AppState>,
    id: String,
    missing: &'static str,
) -> Result<File, ApiError> {
    let file = crate::query_cache::file(&state, id)
        .await
        .map_err(|error| not_found_or(error, missing))?;
    if file.kind != FileKind::File || file.status != FileStatus::Ready {
        return Err(ApiError::not_found(missing));
    }
    Ok(file)
}

/// Map an internal failure onto the response the client expects.
pub(crate) fn database_error(error: DbError) -> ApiError {
    tracing::error!(%error, "file query failed");
    ApiError::internal("database error")
}

/// `404` when the row was simply absent, `500` when the query itself broke.
pub(crate) fn not_found_or(error: DbError, message: &'static str) -> ApiError {
    if error.is_not_found() {
        ApiError::not_found(message)
    } else {
        database_error(error)
    }
}

pub(crate) fn selection_ids(ids: &[String], empty: bool) -> Result<String, ApiError> {
    if (!empty && ids.is_empty())
        || ids.len() > 5000
        || ids.iter().any(|id| id.is_empty() || id.len() > 128)
        || ids.iter().collect::<std::collections::HashSet<_>>().len() != ids.len()
    {
        return Err(ApiError::bad_request("请选择不重复的文件，最多 5000 项"));
    }
    serde_json::to_string(ids).map_err(|_| ApiError::bad_request("invalid selection"))
}
