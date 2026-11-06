//! Expiring bearer URLs for downloading one original file.
//!
//! The URL token is only a capability for one file. Its SHA-256 digest is
//! persisted for indexed lookup while the token itself is retained so an
//! authenticated owner can inspect an existing link after a restart. Delivery
//! is delegated to the normal file reader and therefore keeps the existing
//! streaming, Range and validator behaviour.

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{Path, State},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::RngCore as _;
use rusqlite::{OptionalExtension as _, params};

use revaro_core::{
    ApiError, Timestamp,
    api::files::{TemporaryDownloadLink, TemporaryDownloadLinkRequest},
    model::{FileKind, FileStatus},
};

use crate::{
    auth::{extract::AuthUser, token_hash},
    modules::files::service::{lookup_file, ready_file, serve_file},
    state::AppState,
};

const DEFAULT_EXPIRY_SECONDS: i64 = 24 * 60 * 60;
const ALLOWED_EXPIRIES: [i64; 3] = [60 * 60, DEFAULT_EXPIRY_SECONDS, 7 * 24 * 60 * 60];

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route(
        "/files/{id}/temporary-link",
        axum::routing::get(status).post(create).delete(revoke),
    )
}

pub fn public_routes() -> Router<Arc<AppState>> {
    Router::new().route("/d/{token}", axum::routing::get(download))
}

fn db(error: rusqlite::Error) -> ApiError {
    tracing::error!(%error, "temporary download link query failed");
    ApiError::internal("database error")
}

fn make_token() -> String {
    let mut bytes = [0_u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn link_status(
    base: &str,
    token: Option<String>,
    created: Option<String>,
    expires: Option<String>,
    revoked: bool,
) -> Result<TemporaryDownloadLink, ApiError> {
    let created_at = created
        .map(|value| Timestamp::parse(&value))
        .transpose()
        .map_err(|_| ApiError::internal("invalid temporary link timestamp"))?;
    let expires_at = expires
        .map(|value| Timestamp::parse(&value))
        .transpose()
        .map_err(|_| ApiError::internal("invalid temporary link timestamp"))?;
    let active = !revoked && expires_at.is_some_and(|value| value > Timestamp::now());
    Ok(TemporaryDownloadLink {
        active,
        url: active.then(|| format!("{base}/d/{}", token.unwrap_or_default())),
        created_at,
        expires_at,
        revoked,
    })
}

async fn status(
    State(state): State<Arc<AppState>>,
    _user: AuthUser,
    Path(id): Path<String>,
) -> Result<Json<TemporaryDownloadLink>, ApiError> {
    let base = state.config.base_url.clone();
    state
        .db
        .call_api(move |connection| {
            let row = connection
                .query_row(
                    "SELECT l.token,l.created_at,l.expires_at,l.revoked_at FROM temporary_download_links l JOIN files f ON f.id=l.file_id WHERE l.file_id=?1 AND f.deleted_at IS NULL AND f.kind='file' AND f.status='ready'",
                    [&id],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, Option<String>>(3)?,
                        ))
                    },
                )
                .optional()
                .map_err(db)?;
            match row {
                Some((token, created, expires, revoked_at)) => link_status(
                    &base,
                    Some(token),
                    Some(created),
                    Some(expires),
                    revoked_at.is_some(),
                )
                .map(Json),
                None => Ok(Json(TemporaryDownloadLink::default())),
            }
        })
        .await
}

async fn create(
    State(state): State<Arc<AppState>>,
    _user: AuthUser,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Result<(http::StatusCode, Json<TemporaryDownloadLink>), ApiError> {
    let request = if body.is_empty() {
        TemporaryDownloadLinkRequest::default()
    } else {
        serde_json::from_slice::<TemporaryDownloadLinkRequest>(&body)
            .map_err(|_| crate::error::invalid_json())?
    };
    let lifetime = request.expires_in_seconds.unwrap_or(DEFAULT_EXPIRY_SECONDS);
    if !ALLOWED_EXPIRIES.contains(&lifetime) {
        return Err(ApiError::bad_request(
            "temporary link expiry must be 1 hour, 24 hours, or 7 days",
        ));
    }
    let token = make_token();
    let hash = token_hash(&token);
    let now = Timestamp::now();
    let expires_at = Timestamp::from_unix_millis(
        now.unix_millis()
            .saturating_add(lifetime.saturating_mul(1000)),
    );
    let base = state.config.base_url.clone();
    let response = state
        .db
        .call_api(move |connection| {
            let tx = connection
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(db)?;
            let file = lookup_file(&tx, &id)
                .map_err(|_| ApiError::not_found("ready file not found"))?;
            if file.kind != FileKind::File || file.status != FileStatus::Ready {
                return Err(ApiError::not_found("ready file not found"));
            }
            tx.execute(
                "INSERT INTO temporary_download_links(file_id,token,token_hash,created_at,expires_at,revoked_at) VALUES(?1,?2,?3,?4,?5,NULL) ON CONFLICT(file_id) DO UPDATE SET token=excluded.token,token_hash=excluded.token_hash,created_at=excluded.created_at,expires_at=excluded.expires_at,revoked_at=NULL",
                params![id, token, hash, now.to_rfc3339(), expires_at.to_rfc3339()],
            )
            .map_err(db)?;
            tx.commit().map_err(db)?;
            link_status(
                &base,
                Some(token),
                Some(now.to_rfc3339()),
                Some(expires_at.to_rfc3339()),
                false,
            )
        })
        .await?;
    Ok((http::StatusCode::CREATED, Json(response)))
}

async fn revoke(
    State(state): State<Arc<AppState>>,
    _user: AuthUser,
    Path(id): Path<String>,
) -> Result<http::StatusCode, ApiError> {
    let now = Timestamp::now().to_rfc3339();
    state
        .db
        .call_api(move |connection| {
            connection
                .execute(
                    "UPDATE temporary_download_links SET revoked_at=?1 WHERE file_id=?2",
                    params![now, id],
                )
                .map_err(db)?;
            Ok(())
        })
        .await?;
    Ok(http::StatusCode::NO_CONTENT)
}

async fn download(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
    headers: http::HeaderMap,
) -> Result<axum::response::Response, ApiError> {
    if token.len() != 43
        || !token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(ApiError::not_found("temporary download link not found"));
    }
    let hash = token_hash(&token);
    let file_id = state
        .db
        .call_api(move |connection| {
            connection
                .query_row(
                    "SELECT l.file_id FROM temporary_download_links l JOIN files f ON f.id=l.file_id WHERE l.token_hash=?1 AND l.revoked_at IS NULL AND julianday(l.expires_at)>julianday('now') AND f.deleted_at IS NULL AND f.kind='file' AND f.status='ready'",
                    [hash],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(db)?
                .ok_or_else(|| ApiError::not_found("temporary download link not found"))
        })
        .await?;
    let file = ready_file(state.clone(), file_id, "temporary download link not found").await?;
    let mut response = serve_file(state, file, false, headers).await?;
    let response_headers = response.headers_mut();
    response_headers.insert(
        http::header::CACHE_CONTROL,
        "no-store".parse().expect("valid"),
    );
    response_headers.insert(
        http::header::REFERRER_POLICY,
        "no-referrer".parse().expect("valid"),
    );
    response_headers.insert(
        http::header::HeaderName::from_static("x-robots-tag"),
        "noindex, nofollow, noarchive".parse().expect("valid"),
    );
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_tokens_are_unpredictable_url_safe_values() {
        let token = make_token();
        assert_eq!(token.len(), 43);
        assert!(
            token
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        );
    }
}
