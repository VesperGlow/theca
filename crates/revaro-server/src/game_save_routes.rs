//! Private, versioned Galgame save storage.
//!
//! Save bytes deliberately bypass the user file table.  They are addressed by
//! the stable internal game id and authenticated username, and only this
//! module can enumerate them.  Each revision gets its own immutable object key;
//! this makes retries and concurrent devices safe even when the metadata
//! transaction rejects a stale writer.

use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{Path, State},
    response::{IntoResponse, Response},
    routing::get,
};
use http::{HeaderMap, StatusCode, header};
use revaro_core::{ApiError, Timestamp, keys::sha256_hex};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use std::sync::Arc;

use crate::{auth::AuthUser, state::AppState};

const MAX_SAVE_BYTES: usize = 64 * 1024 * 1024;
const MAX_SAVE_PATH: usize = 1024;
const SAVE_ROOT: &str = "galgame-saves/";

#[derive(Debug, Clone, Serialize)]
struct SaveEntry {
    path: String,
    size: i64,
    etag: String,
    revision: i64,
    updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    content_hash: Option<String>,
    conflicts: i64,
}

#[derive(Debug, Clone, Serialize)]
struct SaveList {
    game_id: String,
    generation: i64,
    revision: i64,
    files: Vec<SaveEntry>,
    conflicts: Vec<SaveConflict>,
}

#[derive(Debug, Clone, Serialize)]
struct SaveConflict {
    id: String,
    path: String,
    base_revision: i64,
    current_revision: i64,
    created_at: String,
}

#[derive(Debug, Clone, Serialize)]
struct SaveWritten {
    path: String,
    size: i64,
    etag: String,
    revision: i64,
    updated_at: String,
}

fn db(error: rusqlite::Error) -> ApiError {
    tracing::error!(%error, "galgame save database query failed");
    ApiError::internal("游戏存档数据库操作失败")
}

fn validate_path(path: &str) -> Result<String, ApiError> {
    let path = path.trim_matches('/').replace('\\', "/");
    if path.is_empty()
        || path.len() > MAX_SAVE_PATH
        || path.contains('\0')
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(ApiError::bad_request("无效的游戏存档路径"));
    }
    Ok(path)
}

fn owner_key(owner: &str) -> String {
    sha256_hex(owner.as_bytes())
}

// Revaro currently has one administrator account.  Keep the save owner scope
// stable across username changes; using the display/login name here would make
// an otherwise harmless rename hide every existing cloud save.
fn owner_scope(_user: &AuthUser) -> String {
    "local-administrator-v1".to_owned()
}

pub(crate) fn save_space(user: &AuthUser, game_id: &str) -> String {
    format!(
        "revaro-private-{}",
        sha256_hex(format!("{}:{game_id}", owner_scope(user)).as_bytes())
    )
}

fn object_key(
    owner: &str,
    game_id: &str,
    generation: i64,
    path: &str,
    content_hash: &str,
) -> String {
    format!(
        "{SAVE_ROOT}{}/{}/generation-{generation}/files/{}/{}",
        owner_key(owner),
        game_id,
        sha256_hex(path.as_bytes()),
        content_hash,
    )
}

fn generation(c: &rusqlite::Connection, id: &str, owner: &str) -> Result<i64, ApiError> {
    c.query_row(
        "SELECT generation FROM game_save_generations WHERE game_id=?1 AND owner=?2",
        params![id, owner],
        |r| r.get(0),
    )
    .optional()
    .map(|value| value.unwrap_or(0))
    .map_err(db)
}

fn request_generation(headers: &HeaderMap) -> Result<i64, ApiError> {
    let Some(value) = headers.get("x-save-generation") else {
        return Ok(0);
    };
    value
        .to_str()
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|value| *value >= 0)
        .ok_or_else(|| ApiError::bad_request("无效的存档重置版本"))
}

fn check_generation(
    c: &rusqlite::Connection,
    id: &str,
    owner: &str,
    expected: i64,
) -> Result<(), ApiError> {
    if generation(c, id, owner)? != expected {
        return Err(
            ApiError::new(409, "游戏进度已重置，请重新启动游戏").with_code("save_reset".into())
        );
    }
    Ok(())
}

fn revision(headers: &HeaderMap) -> Result<i64, ApiError> {
    let value = headers
        .get("if-match")
        .or_else(|| headers.get("x-save-revision"));
    let Some(value) = value else { return Ok(0) };
    let value = value
        .to_str()
        .map_err(|_| ApiError::bad_request("无效的存档版本"))?
        .trim_matches('"')
        .trim();
    value
        .parse::<i64>()
        .ok()
        .filter(|value| *value >= 0)
        .ok_or_else(|| ApiError::bad_request("无效的存档版本"))
}

async fn authorize(state: &Arc<AppState>, id: String, _user: &AuthUser) -> Result<(), ApiError> {
    // lookup_short is intentionally not used here: the public short id is a
    // navigation alias, while save ownership is tied to the immutable game id.
    // Progress management remains available when the source is unavailable.
    state
        .db
        .call_api(move |c| {
            c.query_row("SELECT 1 FROM games WHERE id=?1", [id], |_| Ok(()))
                .optional()
                .map_err(db)?
                .ok_or_else(|| ApiError::not_found("游戏不存在"))
        })
        .await
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/library/games/{id}/saves", get(list).delete(reset))
        .route(
            "/library/games/{id}/saves/conflicts/{conflict_id}",
            get(read_conflict),
        )
        .route(
            "/library/games/{id}/saves/{*path}",
            get(read).put(write).delete(remove),
        )
        .layer(axum::extract::DefaultBodyLimit::max(MAX_SAVE_BYTES))
}

/// Remove all save objects after the game row is deleted.  Keeping this in the
/// save module lets game deletion follow the same explicit cleanup rule while
/// the SQL triggers retain retryable cleanup entries on storage failure.
pub(crate) async fn purge_game_saves(state: &Arc<AppState>, id: &str) -> Result<(), ApiError> {
    let prefix = SAVE_ROOT.to_string();
    let objects = state.store.list_prefix(&prefix).await.map_err(|error| {
        tracing::error!(%error, game_id = id, "game save listing failed");
        ApiError::unavailable("游戏存档清理失败，游戏未删除")
    })?;
    let marker = format!("/{id}/");
    let keys: Vec<String> = objects
        .into_iter()
        .filter(|object| object.key.contains(&marker))
        .map(|object| object.key)
        .collect();
    state.store.delete_many(&keys).await.map_err(|error| {
        tracing::error!(%error, game_id = id, "game save purge failed");
        ApiError::unavailable("游戏存档清理失败，游戏未删除")
    })
}

async fn list(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(id): Path<String>,
) -> Result<axum::Json<SaveList>, ApiError> {
    authorize(&state, id.clone(), &user).await?;
    let owner = owner_scope(&user);
    state
        .db
        .call_api(move |c| {
            let tx = c.transaction().map_err(db)?;
            let c = &tx;
            let mut statement = c
                .prepare(
                    "SELECT s.path,s.size,s.etag,s.revision,s.updated_at,s.content_hash,
                     (SELECT COUNT(*) FROM game_save_conflicts x
                      WHERE x.game_id=s.game_id AND x.owner=s.owner AND x.path=s.path)
                     FROM game_saves s WHERE s.game_id=?1 AND s.owner=?2 ORDER BY s.path",
                )
                .map_err(db)?;
            let mut rows = statement.query(params![id, owner]).map_err(db)?;
            let mut files = Vec::new();
            let mut max_revision = 0;
            while let Some(row) = rows.next().map_err(db)? {
                let revision: i64 = row.get(3).map_err(db)?;
                max_revision = max_revision.max(revision);
                files.push(SaveEntry {
                    path: row.get(0).map_err(db)?,
                    size: row.get(1).map_err(db)?,
                    etag: row.get(2).map_err(db)?,
                    revision,
                    updated_at: row.get(4).map_err(db)?,
                    content_hash: row.get(5).map_err(db)?,
                    conflicts: row.get(6).map_err(db)?,
                });
            }
            drop(rows);
            drop(statement);
            let mut conflicts_statement = c
                .prepare(
                    "SELECT id,path,base_revision,current_revision,created_at
                     FROM game_save_conflicts WHERE game_id=?1 AND owner=?2
                     ORDER BY created_at DESC LIMIT 256",
                )
                .map_err(db)?;
            let conflicts = conflicts_statement
                .query_map(params![id, owner], |row| {
                    Ok(SaveConflict {
                        id: row.get(0)?,
                        path: row.get(1)?,
                        base_revision: row.get(2)?,
                        current_revision: row.get(3)?,
                        created_at: row.get(4)?,
                    })
                })
                .map_err(db)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db)?;
            Ok(SaveList {
                generation: generation(c, &id, &owner)?,
                game_id: id,
                revision: max_revision,
                files,
                conflicts,
            })
        })
        .await
        .map(axum::Json)
}

async fn reset(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authorize(&state, id.clone(), &user).await?;
    let owner = owner_scope(&user);
    let next = state.db.call_api({
        let id = id.clone();
        let owner = owner.clone();
        move |c| {
            let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(db)?;
            tx.execute("INSERT INTO game_save_generations(game_id,owner,generation) VALUES(?1,?2,1) ON CONFLICT(game_id,owner) DO UPDATE SET generation=generation+1", params![id, owner]).map_err(db)?;
            // Both tables have durable object_cleanup triggers for retrying
            // physical removal if the object store is temporarily unavailable.
            tx.execute("DELETE FROM game_saves WHERE game_id=?1 AND owner=?2", params![id, owner]).map_err(db)?;
            tx.execute("DELETE FROM game_save_conflicts WHERE game_id=?1 AND owner=?2", params![id, owner]).map_err(db)?;
            let next = generation(&tx, &id, &owner)?;
            tx.commit().map_err(db)?;
            Ok(next)
        }
    }).await?;
    let prefix = format!("{SAVE_ROOT}{}/{id}/", owner_key(&owner));
    let cleanup_error = |error| {
        tracing::warn!(%error, game_id = id, "reset game save object cleanup failed");
        ApiError::unavailable("进度已重置，但云存档文件清理未完成，请重试")
    };
    let objects = state
        .store
        .list_prefix(&prefix)
        .await
        .map_err(cleanup_error)?;
    let keys = objects
        .into_iter()
        .filter(|object| {
            let suffix = object.key.strip_prefix(&prefix).unwrap_or("");
            // Include pre-generation saves, but never delete a new session's writes.
            !suffix.starts_with("generation-")
                || suffix
                    .strip_prefix("generation-")
                    .and_then(|suffix| suffix.split('/').next())
                    .and_then(|value| value.parse::<i64>().ok())
                    .is_some_and(|value| value < next)
        })
        .map(|object| object.key)
        .collect::<Vec<_>>();
    state
        .store
        .delete_many(&keys)
        .await
        .map_err(cleanup_error)?;
    Ok(Json(
        serde_json::json!({"game_id": id, "generation": next, "save_space": save_space(&user, &id)}),
    ))
}

async fn read(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path((id, raw_path)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let path = validate_path(&raw_path)?;
    authorize(&state, id.clone(), &user).await?;
    let owner = owner_scope(&user);
    let key = state
        .db
        .call_api({
            let id = id.clone();
            let path = path.clone();
            let owner = owner.clone();
            move |c| {
                c.query_row(
                    "SELECT object_key,etag,revision,size FROM game_saves WHERE game_id=?1 AND owner=?2 AND path=?3",
                    params![id, owner, path],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?, row.get::<_, i64>(3)?)),
                )
                .optional()
                .map_err(db)?
                .ok_or_else(|| ApiError::not_found("游戏存档不存在"))
            }
        })
        .await?;
    let bytes = state
        .store
        .read(&key.0, MAX_SAVE_BYTES)
        .await
        .map_err(|error| {
            tracing::warn!(%error, "game save object read failed");
            ApiError::unavailable("游戏存档暂时不可用")
        })?;
    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, bytes.len().to_string())
        .header(header::ETAG, format!("\"{}\"", key.1))
        .header("x-save-revision", key.2.to_string())
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(bytes))
        .expect("valid save response"))
}

async fn read_conflict(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path((id, conflict_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    authorize(&state, id.clone(), &user).await?;
    let owner = owner_scope(&user);
    let (key, path) = state
        .db
        .call_api(move |c| {
            c.query_row(
                "SELECT object_key,path FROM game_save_conflicts WHERE id=?1 AND game_id=?2 AND owner=?3",
                params![conflict_id, id, owner],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(db)?
            .ok_or_else(|| ApiError::not_found("游戏存档冲突不存在"))
        })
        .await?;
    let bytes = state
        .store
        .read(&key, MAX_SAVE_BYTES)
        .await
        .map_err(|_| ApiError::unavailable("游戏存档冲突暂时不可用"))?;
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, bytes.len().to_string())
        .header("x-save-path", path)
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(bytes))
        .expect("valid save conflict response"))
}

async fn write(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path((id, raw_path)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let path = validate_path(&raw_path)?;
    let base_revision = revision(&headers)?;
    let expected_generation = request_generation(&headers)?;
    if body.len() > MAX_SAVE_BYTES {
        return Err(ApiError::payload_too_large("单个游戏存档最大 64 MiB"));
    }
    authorize(&state, id.clone(), &user).await?;
    let owner = owner_scope(&user);
    let content_hash = sha256_hex(&body);
    let candidate_revision = base_revision.saturating_add(1);
    let candidate_key = object_key(&owner, &id, expected_generation, &path, &content_hash);
    let info = state
        .store
        .put_immutable(&candidate_key, &body)
        .await
        .map_err(|error| {
            tracing::error!(%error, "game save object write failed");
            ApiError::unavailable("游戏存档上传失败，请稍后重试")
        })?;
    let info_size = info.size;
    let info_etag = info.etag.clone();
    let now = Timestamp::now().to_rfc3339();
    let conflict_id = crate::ids::new_id();
    let result = state
        .db
        .call_api({
            let id = id.clone();
            let owner = owner.clone();
            let path = path.clone();
            let content_hash = content_hash.clone();
            let candidate_key = candidate_key.clone();
            let conflict_id = conflict_id.clone();
            let now = now.clone();
            move |c| {
                let tx = c
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                    .map_err(db)?;
                check_generation(&tx, &id, &owner, expected_generation)?;
                let current: Option<(i64, String, String)> = tx
                    .query_row(
                        "SELECT revision,content_hash,object_key FROM game_saves WHERE game_id=?1 AND owner=?2 AND path=?3",
                        params![id, owner, path],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .optional()
                    .map_err(db)?;
                let old_object_key = current.as_ref().map(|(_, _, key)| key.clone());
                if let Some((current_revision, current_hash, _)) = current.as_ref() {
                    if *current_revision != base_revision {
                        if current_hash == &content_hash {
                            tx.commit().map_err(db)?;
                            return Ok(Ok(SaveWritten { path, size: info_size, etag: info_etag.clone(), revision: *current_revision, updated_at: now }));
                        }
                        tx.execute(
                            "INSERT INTO game_save_conflicts(id,game_id,owner,path,object_key,size,content_hash,base_revision,current_revision,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                            params![conflict_id, id, owner, path, candidate_key, info_size, content_hash, base_revision, *current_revision, now],
                        ).map_err(db)?;
                        tx.commit().map_err(db)?;
                        return Ok(Err((*current_revision, conflict_id)));
                    }
                } else if base_revision != 0 {
                    tx.execute(
                        "INSERT INTO game_save_conflicts(id,game_id,owner,path,object_key,size,content_hash,base_revision,current_revision,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,0,?9)",
                        params![conflict_id, id, owner, path, candidate_key, info_size, content_hash, base_revision, now],
                    ).map_err(db)?;
                    tx.commit().map_err(db)?;
                    return Ok(Err((0, conflict_id)));
                }
                let revision = candidate_revision;
                if let Some(old_object_key) = old_object_key
                    && old_object_key != candidate_key
                {
                    tx.execute(
                        "INSERT OR IGNORE INTO object_cleanup(object_key,reason,created_at,updated_at) VALUES(?1,'game save revision replaced',?2,?2)",
                        params![old_object_key, now],
                    ).map_err(db)?;
                }
                tx.execute(
                    "INSERT INTO game_saves(game_id,owner,path,object_key,size,etag,content_hash,revision,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?9) ON CONFLICT(game_id,owner,path) DO UPDATE SET object_key=excluded.object_key,size=excluded.size,etag=excluded.etag,content_hash=excluded.content_hash,revision=excluded.revision,updated_at=excluded.updated_at",
                    params![id, owner, path, candidate_key, info_size, info_etag, content_hash, revision, now],
                ).map_err(db)?;
                tx.commit().map_err(db)?;
                Ok(Ok(SaveWritten { path, size: info_size, etag: info_etag, revision, updated_at: now }))
            }
        })
        .await;
    let result = match result {
        Ok(result) => result,
        Err(error) => {
            let _ = state.store.delete(&candidate_key).await;
            return Err(error);
        }
    };
    match result {
        Ok(written) => Ok((StatusCode::OK, Json(written)).into_response()),
        Err((current_revision, conflict_id)) => {
            // The conflicting bytes remain in the immutable candidate object;
            // the conflict row makes that copy available for recovery.
            Ok((
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": {
                        "status": StatusCode::CONFLICT.as_u16(),
                        "code": "save_conflict",
                        "message": "游戏存档发生冲突",
                    },
                    "current_revision": current_revision,
                    "conflict_id": conflict_id,
                    "path": path,
                })),
            )
                .into_response())
        }
    }
}

async fn remove(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path((id, raw_path)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let path = validate_path(&raw_path)?;
    let base_revision = revision(&headers)?;
    let expected_generation = request_generation(&headers)?;
    authorize(&state, id.clone(), &user).await?;
    let owner = owner_scope(&user);
    let removed = state
        .db
        .call_api(move |c| {
            let tx = c
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(db)?;
            check_generation(&tx, &id, &owner, expected_generation)?;
            let current: Option<(String, i64)> = tx
                .query_row(
                    "SELECT object_key,revision FROM game_saves WHERE game_id=?1 AND owner=?2 AND path=?3",
                    params![id, owner, path],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(db)?;
            let Some((key, current_revision)) = current else {
                tx.commit().map_err(db)?;
                return Ok(None);
            };
            if current_revision != base_revision {
                return Err(ApiError::new(StatusCode::CONFLICT.as_u16(), "游戏存档版本已变化"));
            }
            tx.execute("DELETE FROM game_saves WHERE game_id=?1 AND owner=?2 AND path=?3", params![id, owner, path]).map_err(db)?;
            tx.execute("INSERT OR IGNORE INTO object_cleanup(object_key,reason,created_at,updated_at) VALUES(?1,'game save deleted',?2,?2)", params![key, Timestamp::now().to_rfc3339()]).map_err(db)?;
            tx.commit().map_err(db)?;
            Ok(Some(key))
        })
        .await?;
    if removed.is_some() {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Ok(StatusCode::NOT_FOUND)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use http::Request;
    use http_body_util::BodyExt as _;
    use tower::ServiceExt as _;

    async fn save_request(
        app: &Router,
        method: &str,
        uri: &str,
        generation: i64,
        body: &str,
    ) -> Response {
        app.clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header("origin", "http://localhost:8080")
                    .header("cookie", "revaro_session=save-test-session")
                    .header("x-save-generation", generation.to_string())
                    .body(Body::from(body.to_owned()))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    async fn json(response: Response) -> serde_json::Value {
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap()
    }

    #[tokio::test]
    async fn reset_removes_all_save_types_and_conflicts_without_crossing_scope() {
        let state = crate::router::tests::test_state().await;
        let token_hash = crate::auth::token_hash("save-test-session");
        state.db.call(move |c| {
            c.execute("INSERT INTO settings(key,value,updated_at) VALUES('admin_username','admin','2026-01-01T00:00:00Z')", [])?;
            c.execute("INSERT INTO sessions(id,token_hash,created_at,expires_at) VALUES('save-session',?1,'2026-01-01T00:00:00Z','2999-01-01T00:00:00Z')", [token_hash])?;
            c.execute("INSERT INTO files(id,name,kind,object_key,size,mime_type,status,created_at,updated_at) VALUES('save-file','game.zip','file','blobs/save-file',0,'application/zip','ready','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')", [])?;
            for id in ["save-game", "other-game"] {
                c.execute("INSERT INTO games(id,file_id,name,engine,entry,key_config,updated_at,short_id) VALUES(?1,'save-file','Save game','siglus','Scene.pck','keep key.toml','2026-01-01T00:00:00Z',replace(?1,'-',''))", [id])?;
            }
            Ok(())
        }).await.unwrap();
        let app = crate::router::build(state.clone());
        let base = "/api/library/games/save-game/saves";
        let denied = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(base)
                    .header("origin", "http://localhost:8080")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            save_request(&app, "DELETE", "/api/library/games/missing/saves", 0, "")
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        for path in [
            "savedata/manual.sav",
            "save/auto.sav",
            "save/quick.sav",
            "savedata/system.dat",
        ] {
            assert_eq!(
                save_request(&app, "PUT", &format!("{base}/{path}"), 0, "progress")
                    .await
                    .status(),
                StatusCode::OK
            );
        }
        let conflict = save_request(
            &app,
            "PUT",
            &format!("{base}/savedata/manual.sav"),
            0,
            "conflicting progress",
        )
        .await;
        assert_eq!(conflict.status(), StatusCode::CONFLICT);
        let conflict_id = json(conflict).await["conflict_id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(
            save_request(
                &app,
                "PUT",
                "/api/library/games/other-game/saves/save/slot",
                0,
                "other game"
            )
            .await
            .status(),
            StatusCode::OK
        );
        let other_owner_key = object_key("other-owner", "save-game", 0, "save/slot", "hash");
        state
            .store
            .put_immutable(&other_owner_key, b"other owner")
            .await
            .unwrap();
        state.db.call({
            let key = other_owner_key.clone();
            move |c| {
                c.execute("INSERT INTO game_saves(game_id,owner,path,object_key,size,etag,content_hash,revision,created_at,updated_at) VALUES('save-game','other-owner','save/slot',?1,11,'etag','hash',1,'now','now')", [key])?;
                Ok(())
            }
        }).await.unwrap();
        let late_path = format!("{base}/save/in-flight.sav");
        let (late_write, response) = tokio::join!(
            save_request(&app, "PUT", &late_path, 0, "in-flight progress"),
            save_request(&app, "DELETE", base, 0, "")
        );
        assert!(matches!(
            late_write.status(),
            StatusCode::OK | StatusCode::CONFLICT
        ));
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(json(response).await["generation"], 1);
        let list = json(save_request(&app, "GET", base, 0, "").await).await;
        assert_eq!(list["generation"], 1);
        assert_eq!(list["files"], serde_json::json!([]));
        assert_eq!(list["conflicts"], serde_json::json!([]));
        assert_eq!(
            save_request(
                &app,
                "GET",
                &format!("{base}/conflicts/{conflict_id}"),
                0,
                ""
            )
            .await
            .status(),
            StatusCode::NOT_FOUND
        );
        let stale = save_request(
            &app,
            "PUT",
            &format!("{base}/save/new-slot"),
            0,
            "stale offline progress",
        )
        .await;
        assert_eq!(stale.status(), StatusCode::CONFLICT);
        assert_eq!(json(stale).await["error"]["code"], "save_reset");
        assert_eq!(
            save_request(&app, "DELETE", &format!("{base}/save/quick.sav"), 0, "")
                .await
                .status(),
            StatusCode::CONFLICT
        );
        let private_prefix = format!(
            "{SAVE_ROOT}{}/save-game/",
            owner_key("local-administrator-v1")
        );
        assert!(
            state
                .store
                .list_prefix(&private_prefix)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            save_request(
                &app,
                "GET",
                "/api/library/games/other-game/saves/save/slot",
                0,
                ""
            )
            .await
            .status(),
            StatusCode::OK
        );
        assert_eq!(
            state.store.read(&other_owner_key, 64).await.unwrap(),
            b"other owner"
        );
        state
            .db
            .call(|c| {
                let config: String = c.query_row(
                    "SELECT key_config FROM games WHERE id='save-game'",
                    [],
                    |r| r.get(0),
                )?;
                assert_eq!(config, "keep key.toml");
                assert_eq!(
                    c.query_row("SELECT COUNT(*) FROM files WHERE id='save-file'", [], |r| r
                        .get::<_, i64>(0))?,
                    1
                );
                assert_eq!(
                    c.query_row(
                        "SELECT COUNT(*) FROM game_saves WHERE owner='other-owner'",
                        [],
                        |r| r.get::<_, i64>(0)
                    )?,
                    1
                );
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(
            save_request(
                &app,
                "PUT",
                &format!("{base}/save/new-slot"),
                1,
                "new progress"
            )
            .await
            .status(),
            StatusCode::OK
        );
        state
            .db
            .call(|c| {
                c.execute("UPDATE files SET status='pending' WHERE id='save-file'", [])?;
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(
            json(save_request(&app, "DELETE", base, 1, "").await).await["generation"],
            2
        );
        assert_eq!(
            json(save_request(&app, "DELETE", base, 2, "").await).await["generation"],
            3
        );
    }

    #[test]
    fn save_paths_are_normalized_without_allowing_traversal() {
        assert_eq!(
            validate_path("/savedata/slot01.sav").unwrap(),
            "savedata/slot01.sav"
        );
        assert!(validate_path("../secret").is_err());
        assert!(validate_path("save//slot").is_err());
        assert!(validate_path("save/./slot").is_err());
    }

    #[test]
    fn object_keys_are_scoped_by_owner_game_and_path() {
        let left = object_key("alice", "game-a", 0, "save/slot", "a");
        let right = object_key("bob", "game-a", 0, "save/slot", "a");
        let other_game = object_key("alice", "game-b", 0, "save/slot", "a");
        assert_ne!(left, right);
        assert_ne!(left, other_game);
        assert!(left.starts_with(SAVE_ROOT));
    }

    #[tokio::test]
    async fn authenticated_round_trip_and_stale_write_keep_share_boundary() {
        let state = crate::router::tests::test_state().await;
        let token_hash = crate::auth::token_hash("save-test-session");
        state
            .db
            .call(move |c| {
                c.execute("INSERT INTO settings(key,value,updated_at) VALUES('admin_username','admin','2026-01-01T00:00:00Z')", [])?;
                c.execute("INSERT INTO sessions(id,token_hash,created_at,expires_at) VALUES('save-session',?1,'2026-01-01T00:00:00Z','2999-01-01T00:00:00Z')", [token_hash])?;
                c.execute("INSERT INTO files(id,name,kind,object_key,size,mime_type,status,created_at,updated_at) VALUES('save-file','game.zip','file','blobs/save-file',0,'application/zip','ready','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')", [])?;
                c.execute("INSERT INTO games(id,file_id,name,engine,entry,updated_at,short_id) VALUES('save-game','save-file','Save game','kirikiri2','data.xp3','2026-01-01T00:00:00Z','savegame')", [])?;
                Ok(())
            })
            .await
            .unwrap();
        let app = crate::router::build(state);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/library/games/save-game/saves/savedata/slot.sav")
                    .header("origin", "http://localhost:8080")
                    .header("cookie", "revaro_session=save-test-session")
                    .header("x-save-revision", "0")
                    .body(Body::from("first"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let written: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(written["revision"], 1);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/library/games/save-game/saves/savedata/slot.sav")
                    .header("origin", "http://localhost:8080")
                    .header("cookie", "revaro_session=save-test-session")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.into_body().collect().await.unwrap().to_bytes(),
            "first"
        );
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/library/games/save-game/saves/savedata/slot.sav")
                    .header("origin", "http://localhost:8080")
                    .header("cookie", "revaro_session=save-test-session")
                    .header("x-save-revision", "0")
                    .body(Body::from("second"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/library/games/save-game/saves/savedata/slot.sav")
                    .header("origin", "http://localhost:8080")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
}
