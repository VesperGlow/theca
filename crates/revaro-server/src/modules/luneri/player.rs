//! Same-origin game players and per-request authorized, streaming ZIP reads.
use crate::state::AppState;
use axum::{
    Json, Router,
    body::Body,
    extract::{Path, State},
    response::Response,
    routing::get,
};
use http::{HeaderMap, Method, StatusCode, header};
use revaro_core::{ApiError, model::File};
use rusqlite::OptionalExtension;
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/g/{token}", get(player))
        .route("/g/{token}/", get(player))
        .route("/g/{token}/manifest", get(manifest))
        .route("/g/{token}/index", get(index))
        .route("/g/{token}/archive", get(archive))
        .route("/g/{token}/runtime/{object}", get(share_runtime_object))
        .route(
            "/g/{token}/{*unknown}",
            get(|| async { ApiError::not_found("game endpoint not found") }),
        )
        .merge(private_routes())
        .route("/galgame/{*asset}", get(asset))
        .layer(axum::middleware::from_fn(isolation))
}

#[cfg(test)]
fn validate_entry(entry: &str) -> Result<(), ApiError> {
    revaro_core::luneri::sharing::validate_entry_for_engine("kirikiri2", entry)
}

fn engine_player(engine: &str) -> Result<&'static str, ApiError> {
    revaro_core::luneri::engines::find(engine)
        .map(|adapter| adapter.player)
        .ok_or_else(|| ApiError::bad_request("unsupported Galgame engine"))
}

struct Game {
    file: File,
    engine: String,
    entry: String,
    key_config: Option<String>,
}

async fn lookup(state: &AppState, token: &str) -> Result<Game, ApiError> {
    if !revaro_core::features::valid_share_slug(token) {
        return Err(ApiError::not_found("game share not found"));
    }
    let token = token.to_owned();
    state.db.call_api(move |c| {
        let row: Option<(String, String, String, Option<String>)> = c.query_row(
            "SELECT file_id,engine,entry,key_config FROM shares WHERE token=?1 AND share_type='galgame' AND (expires_at IS NULL OR julianday(expires_at)>julianday('now'))",
            [token], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).optional()
            .map_err(|_| ApiError::internal("game share query failed"))?;
        let (id, engine, entry, key_config) = row.ok_or_else(|| ApiError::not_found("game share not found"))?;
        if revaro_core::luneri::engines::find(&engine).is_none() {
            return Err(ApiError::not_found("game share not found"));
        }
        let file = crate::modules::files::service::lookup_file(c, &id).map_err(|_| ApiError::not_found("game share not found"))?;
        if file.kind != revaro_core::model::FileKind::File || file.status != revaro_core::model::FileStatus::Ready {
            return Err(ApiError::not_found("game share not found"));
        }
        Ok(Game { file, engine, entry, key_config })
    }).await
}

async fn player(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let game = lookup(&state, &token).await?;
    static_response(state, engine_player(&game.engine)?, method, headers).await
}

// Immutable object identity also covers directory resources replaced in place.
fn resource_version(file: &File) -> String {
    revaro_core::keys::sha256_hex(
        format!(
            "{}:{}:{}:{}:{}",
            file.id, file.object_key, file.etag, file.content_hash, file.size
        )
        .as_bytes(),
    )
}

async fn manifest(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let game = lookup(&state, &token).await?;
    // File identity survives link rotation; a replacement object gets separate saves.
    let space = revaro_core::keys::sha256_hex(
        format!("{}:{}", game.file.id, game.file.object_key).as_bytes(),
    );
    let mut meta = serde_json::json!({
        "engine": game.engine, "entry": game.entry, "name": game.file.name, "key_config": game.key_config,
        "archive": format!("/g/{token}/archive"), "save_space": format!("revaro-{space}"),
        "cloud_saves": false,
        "content_version": resource_version(&game.file), "archive_size": game.file.size,
    });
    if super::runtime::is_source(&game.file) {
        let mut source = super::runtime::read_source(&state, &game.file).await?;
        if source.engine != game.engine
            || !matches!(game.engine.as_str(), "kirikiri2" | "bgi" | "siglus")
        {
            return Err(ApiError::bad_request("游戏分享与运行资源引擎不匹配"));
        }
        let file_id = game.file.id.clone();
        let engine = game.engine.clone();
        if let Ok(Some(id)) = state
            .db
            .call_api(move |c| {
                c.query_row(
                    "SELECT id FROM games WHERE file_id=?1 AND engine=?2",
                    rusqlite::params![file_id, engine],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(|_| ApiError::internal("游戏查询失败"))
            })
            .await
        {
            resolve_runtime_resources(&state.store, &id, &mut source.resources);
        }
        if let Some(ref space) = source.legacy_save_space {
            meta["save_space"] = serde_json::json!(space);
        }
        if game.engine == "siglus" {
            meta["startup"] =
                serde_json::json!(super::runtime::startup_paths(&source, &game.entry));
            meta["startup_scene"] =
                serde_json::json!(super::runtime::startup_scene_paths(&source, &game.entry));
        }
        meta["directory"] = serde_json::json!(true);
        meta["runtime_only"] = serde_json::json!(true);
        meta["archive"] = serde_json::Value::Null;
        meta["entries"] = serde_json::Value::Array(source.resources.into_iter().map(|r| {
            let url = format!("/g/{token}/runtime/{}", r.object);
            serde_json::json!({"path":r.path,"size":r.size,"packed":r.size,"offset":r.offset,"method":0,"crc":r.crc,"total":r.total,"etag":format!("\"{}\"",r.object),"url":url,"direct":true,
                "runtime":{"url":url,"offset":r.offset,"total":r.total,"size":r.size,"sha256":r.sha256,"object":r.object}})
        }).collect());
    }
    Ok(Json(meta))
}

async fn share_runtime_object(
    State(s): State<Arc<AppState>>,
    Path((token, object)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let game = lookup(&s, &token).await?;
    if !super::runtime::is_source(&game.file)
        || !matches!(game.engine.as_str(), "kirikiri2" | "bgi" | "siglus")
    {
        return Err(ApiError::not_found("游戏运行资源不存在"));
    }
    let mut source = super::runtime::read_source(&s, &game.file).await?;
    if source.engine != game.engine {
        return Err(ApiError::not_found("游戏运行资源不存在"));
    }
    let file_id = game.file.id.clone();
    let engine = game.engine.clone();
    let id =
        s.db.call_api(move |c| {
            c.query_row(
                "SELECT id FROM games WHERE file_id=?1 AND engine=?2",
                rusqlite::params![file_id, engine],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| ApiError::internal("游戏运行资源查询失败"))?
            .ok_or_else(|| ApiError::not_found("游戏运行资源不存在"))
        })
        .await?;
    resolve_runtime_resources(&s.store, &id, &mut source.resources);
    if !source
        .resources
        .iter()
        .any(|r| r.object == object || r.sha256 == object)
    {
        return Err(ApiError::not_found("游戏运行资源不存在"));
    }
    serve_runtime_object(s, id, object, headers).await
}

async fn index(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let game = lookup(&state, &token).await?;
    if game.engine != "siglus" && game.engine != "bgi" {
        return Err(ApiError::not_found(
            "game index is only available for Siglus and BGI shares",
        ));
    }
    let entries = crate::modules::luneri::entries::archive_index(&state, &game.file).await?;
    Ok(Json(serde_json::json!({
        "engine": game.engine,
        "entry": game.entry,
        "name": game.file.name,
        "save_space": format!("revaro-{}", revaro_core::keys::sha256_hex(format!("{}:{}", game.file.id, game.file.object_key).as_bytes())),
        "cloud_saves": false,
        "entries": entries,
        "content_version": resource_version(&game.file), "archive_size": game.file.size,
        "key_config": game.key_config,
    })))
}

async fn archive(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let game = lookup(&state, &token).await?;
    if super::runtime::is_source(&game.file) {
        return Err(ApiError::not_found("此游戏已替换为独立运行资源"));
    }
    if method != Method::HEAD && !headers.contains_key(header::RANGE) {
        return Err(ApiError::bad_request("game resources require HTTP Range"));
    }
    let permit = state
        .share_slots
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::too_many_requests("game resource transfers busy"))?;
    let mut response =
        crate::modules::files::service::serve_file(state, game.file, false, headers).await?;
    // Invalid units and stale If-Range must never initiate a whole-game download.
    if method != Method::HEAD && response.status() == StatusCode::OK {
        return Err(ApiError::new(412, "Range was not honored; reload the game"));
    }
    response.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        "sandbox; default-src 'none'".parse().unwrap(),
    );
    if !response
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|value| value.as_bytes().starts_with(b"multipart/byteranges"))
    {
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, "application/zip".parse().unwrap());
    }
    let body = std::mem::replace(response.body_mut(), Body::empty());
    *response.body_mut() = crate::transfer::hold_permit(body, permit);
    Ok(response)
}

async fn asset(
    State(state): State<Arc<AppState>>,
    Path(asset): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    static_response(state, &asset, method, headers).await
}

pub(crate) async fn static_response(
    state: Arc<AppState>,
    asset: &str,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    // No SPA fallback, arbitrary filesystem paths, or game files in this namespace.
    if !matches!(
        asset,
        "bootstrap.js"
            | "upscale/presentation.js"
            | "upscale/presentation.css"
            | "upscale/sr.js"
            | "upscale/cunny/fast.js"
            | "upscale/cunny/4x16.js"
            | "upscale/cunny/convert.py"
            | "upscale/cunny/CuNNy-fast-NVL.hlsl"
            | "upscale/cunny/CuNNy-4x16-NVL.hlsl"
            | "upscale/cunny/SOURCE.md"
            | "upscale/cunny/COPYING"
            | "upscale/cunny/COPYING.LESSER"
            | "cloud-saves.js"
            | "kirikiri2/index.html"
            | "kirikiri2/player.js"
            | "kirikiri2/input.js"
            | "kirikiri2/early.js"
            | "kirikiri2/uniforms.js"
            | "kirikiri2/player.css"
            | "kirikiri2/index.js"
            | "kirikiri2/index.wasm"
            | "kirikiri2/vlfs.js"
            | "kirikiri2/assets.zip"
            | "kirikiri2/jszip.min.js"
            | "kirikiri2/ENGINE-LICENSE.txt"
            | "kirikiri2/SOURCE.md"
            | "siglus/index.html"
            | "siglus/player.js"
            | "siglus/renderer.js"
            | "siglus/resource-worker.js"
            | "siglus/resource-cache.js"
            | "siglus/resource-loader.js"
            | "siglus/resource-io.js"
            | "siglus/diagnostics.js"
            | "siglus/fflate.js"
            | "siglus/FFLATE-LICENSE.txt"
            | "siglus/ENGINE-LICENSE.txt"
            | "siglus/CPAL-LICENSE.txt"
            | "siglus/pkg/game_launcher.js"
            | "siglus/pkg/game_launcher_bg.wasm"
            | "siglus/pkg/SOURCE_REVISION"
            | "siglus/pkg/SHA256SUMS"
            | "bgi/index.html"
            | "bgi/player.js"
            | "bgi/worker.js"
            | "bgi/style.css"
            | "bgi/audio-worklet.js"
            | "bgi/pkg/ethornell_web.js"
            | "bgi/pkg/ethornell_web_bg.wasm"
            | "bgi/pkg/SOURCE_REVISION"
            | "bgi/pkg/SHA256SUMS"
            | "bgi/ENGINE-LICENSE.txt"
    ) {
        return Err(ApiError::not_found("player asset not found"));
    }
    let path = state.config.web_dir.join("galgame").join(asset);
    if !tokio::fs::metadata(path).await.is_ok_and(|m| m.is_file()) {
        return Err(ApiError::unavailable(
            "Galgame player unavailable; install the player assets and rebuild web",
        ));
    }
    let uri = format!("/galgame/{asset}")
        .parse()
        .expect("allowlisted asset URI");
    Ok(crate::web::serve(State(state), method, headers, uri).await)
}

async fn isolation(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let path = request.uri().path();
    let is_runtime_object = path.contains("/runtime/");
    let cache_control = if is_runtime_object {
        if path.starts_with("/g/") {
            "public, max-age=31536000, immutable"
        } else {
            "private, max-age=31536000, immutable"
        }
    } else {
        "no-store"
    };
    let mut response = next.run(request).await;
    for (name, value) in [
        ("cross-origin-opener-policy", "same-origin"),
        ("cross-origin-embedder-policy", "require-corp"),
        ("cross-origin-resource-policy", "same-origin"),
        ("cache-control", cache_control),
        ("referrer-policy", "no-referrer"),
        ("x-robots-tag", "noindex, nofollow, noarchive"),
    ] {
        response.headers_mut().insert(
            http::header::HeaderName::from_static(name),
            value.parse().unwrap(),
        );
    }
    response
}

// Library launches share the exact player assets and data contracts, with a session
// on every request. They never create or modify a public share.
fn private_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/p/{id}", get(library_player))
        .route("/p/{id}/", get(library_player))
        .route("/p/{id}/manifest", get(library_manifest))
        .route("/p/{id}/index", get(library_index))
        .route("/p/{id}/archive", get(library_archive))
        .route("/p/{id}/runtime/{object}", get(library_runtime_object))
        .route(
            "/p/{id}/{*unknown}",
            get(|| async { ApiError::not_found("game endpoint not found") }),
        )
}
async fn library_player(
    State(s): State<Arc<AppState>>,
    _u: crate::auth::AuthUser,
    Path(id): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (g, _) = crate::modules::luneri::catalog::lookup_short(&s, id).await?;
    static_response(s, engine_player(&g.engine)?, method, headers).await
}
async fn library_metadata(
    s: &Arc<AppState>,
    id: String,
    user: &crate::auth::AuthUser,
) -> Result<serde_json::Value, ApiError> {
    let (g, f) = crate::modules::luneri::catalog::lookup_short(s, id.clone()).await?;
    let file_id = f.id.clone();
    s.db.call_api(move |c| {
        c.execute(
            "INSERT INTO library_state(file_id,last_opened,last_opened_sort) VALUES(?1,?2,revaro_timestamp(?2)) ON CONFLICT(file_id) DO UPDATE SET last_opened=excluded.last_opened,last_opened_sort=excluded.last_opened_sort",
            rusqlite::params![file_id, revaro_core::Timestamp::now().to_rfc3339()],
        )
        .map_err(|error| {
            tracing::error!(%error, "game launch activity update failed");
            ApiError::internal("游戏打开记录保存失败")
        })?;
        Ok(())
    }).await?;
    let space = revaro_core::keys::sha256_hex(format!("{}:{}", f.id, f.object_key).as_bytes());
    let mut meta = serde_json::json!({"engine":g.engine,"entry":g.entry,"name":g.name,"key_config":g.key_config,"save_space":crate::modules::luneri::saves::save_space(user, &g.id),"legacy_save_space":format!("revaro-{space}"),"archive":format!("/p/{id}/archive"),"game_id":g.id.clone(),"cloud_saves":true,"save_api":format!("/api/library/games/{}/saves",g.id)});
    meta["content_version"] = serde_json::Value::String(resource_version(&f));
    meta["archive_size"] = serde_json::json!(f.size);
    if super::runtime::is_source(&f) {
        let mut source = super::runtime::read_source(s, &f).await?;
        resolve_runtime_resources(&s.store, &g.id, &mut source.resources);
        if let Some(ref space) = source.legacy_save_space {
            meta["legacy_save_space"] = serde_json::json!(space);
        }
        meta["runtime_only"] = serde_json::json!(true);
        meta["runtime_version"] = serde_json::json!(source.version);
        if g.engine == "siglus" {
            meta["startup"] = serde_json::json!(super::runtime::startup_paths(&source, &g.entry));
            meta["startup_scene"] =
                serde_json::json!(super::runtime::startup_scene_paths(&source, &g.entry));
        }
        meta["directory"] = serde_json::json!(true);
        meta["archive"] = serde_json::Value::Null;
        meta["archive_size"] = serde_json::json!(0);
        meta["entries"] = serde_json::Value::Array(source.resources.into_iter().map(|r| {
            let url = format!("/p/{id}/runtime/{}",r.object);
            serde_json::json!({"path":r.path,"size":r.size,"packed":r.size,"offset":r.offset,"method":0,"crc":r.crc,"total":r.total,"etag":format!("\"{}\"",r.object),"url":url,"direct":true,
                "runtime":{"url":url,"offset":r.offset,"total":r.total,"size":r.size,"sha256":r.sha256,"object":r.object}})
        }).collect());
        return Ok(meta);
    }
    if f.kind == revaro_core::model::FileKind::Directory {
        let files = crate::modules::luneri::catalog::directory_files(s, f.id).await?;
        meta["directory"] = serde_json::Value::Bool(true);
        let versions: Vec<_> = files
            .iter()
            .map(|(path, file)| (path, resource_version(file)))
            .collect();
        meta["content_version"] = serde_json::json!(revaro_core::keys::sha256_hex(
            serde_json::to_string(&versions)
                .map_err(|_| ApiError::internal("游戏版本编码失败"))?
                .as_bytes(),
        ));
        meta["entries"]=serde_json::Value::Array(files.into_iter().map(|(path,f)|serde_json::json!({"path":path,"size":f.size,"packed":f.size,"offset":0,"method":0,"crc":null,"total":f.size,"content_version":resource_version(&f),"url":format!("/api/library/games/{}/resources/{}",g.id,f.id)})).collect());
    }
    Ok(meta)
}
async fn library_manifest(
    State(s): State<Arc<AppState>>,
    user: crate::auth::AuthUser,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    library_metadata(&s, id, &user).await.map(Json)
}
async fn library_index(
    State(s): State<Arc<AppState>>,
    user: crate::auth::AuthUser,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mut meta = library_metadata(&s, id.clone(), &user).await?;
    if meta["runtime_only"] == true {
        return Ok(Json(meta));
    }
    let (game, file) = super::catalog::lookup_short(&s, id.clone()).await?;
    let prepared = match super::runtime::manifest(&s, &game.id, &file).await {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(%error,game_id=%game.id,"runtime manifest bypassed");
            None
        }
    };
    if meta.get("entries").is_none() {
        if file.name.to_ascii_lowercase().ends_with(".7z") {
            if prepared.is_none() {
                return Err(ApiError::conflict(
                    "7z 游戏尚在预处理中，请在游戏库查看进度",
                ));
            }
            meta["directory"] = serde_json::json!(true);
            meta["entries"] = serde_json::json!([]);
        } else {
            meta["entries"] = serde_json::to_value(super::entries::archive_index(&s, &file).await?)
                .map_err(|_| ApiError::internal("游戏索引编码失败"))?;
        }
    }
    if let Some(prepared) = prepared {
        meta["runtime_version"] = serde_json::json!(prepared.version);
        meta["startup"] = serde_json::json!(super::runtime::startup_paths(&prepared, &game.entry));
        meta["startup_scene"] =
            serde_json::json!(super::runtime::startup_scene_paths(&prepared, &game.entry));
        let entries = meta["entries"].as_array_mut().unwrap();
        for resource in prepared.resources {
            let derived = serde_json::json!({"url":format!("/p/{id}/runtime/{}",resource.object),"offset":resource.offset,"total":resource.total,"size":resource.size,"sha256":resource.sha256,"object":resource.object});
            if let Some(entry) = entries
                .iter_mut()
                .find(|entry| entry["path"].as_str() == Some(&resource.path))
            {
                let fallback = entry.clone();
                entry["fallback"] = fallback;
                entry["runtime"] = derived.clone();
                entry["url"] = derived["url"].clone();
                entry["etag"] = serde_json::json!(format!("\"{}\"", resource.object));
                entry["offset"] = serde_json::json!(resource.offset);
                entry["packed"] = serde_json::json!(resource.size);
                entry["size"] = serde_json::json!(resource.size);
                entry["total"] = serde_json::json!(resource.total);
                entry["method"] = serde_json::json!(0);
                entry["crc"] = serde_json::json!(resource.crc);
                entry["direct"] = serde_json::json!(true);
            } else {
                entries.push(serde_json::json!({"path":resource.path,"size":resource.size,"packed":resource.size,"offset":resource.offset,"method":0,"crc":resource.crc,"total":resource.total,"etag":format!("\"{}\"", resource.object),"url":derived["url"],"direct":true,"runtime":derived}));
            }
        }
    }
    Ok(Json(meta))
}
async fn library_runtime_object(
    State(s): State<Arc<AppState>>,
    _u: crate::auth::AuthUser,
    Path((id, object)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (game, _) = super::catalog::lookup_short(&s, id).await?;
    serve_runtime_object(s, game.id, object, headers).await
}

fn resolve_runtime_resources(
    store: &crate::storage::LocalStore,
    game_id: &str,
    resources: &mut [super::runtime::Resource],
) {
    if !resources.iter().any(|r| r.object != r.sha256) {
        return;
    }
    let game_hash = revaro_core::keys::sha256_hex(game_id.as_bytes());
    let dir = store.root().join("galgame-runtime-v1").join(&game_hash);
    if let Ok(entries) = std::fs::read_dir(dir) {
        let existing: std::collections::HashSet<String> = entries
            .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().to_string()))
            .collect();
        for r in resources.iter_mut() {
            if r.object != r.sha256 && !existing.contains(&r.object) && existing.contains(&r.sha256)
            {
                r.object = r.sha256.clone();
                r.offset = 0;
                r.total = r.size;
            }
        }
    }
}

async fn serve_runtime_object(
    s: Arc<AppState>,
    game_id: String,
    object: String,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if object.len() != 64
        || !object
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return Err(ApiError::not_found("游戏运行资源不存在"));
    }
    let key = format!(
        "galgame-runtime-v1/{}/{object}",
        revaro_core::keys::sha256_hex(game_id.as_bytes())
    );
    let query_key = key.clone();
    let query_game_id = game_id.clone();
    let exists = s
        .db
        .call_api(move |c| {
            let in_runtime_objects: bool = c
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM game_runtime_objects WHERE game_id=?1 AND object_key=?2)",
                    rusqlite::params![query_game_id, query_key],
                    |r| r.get(0),
                )
                .map_err(|_| ApiError::internal("游戏运行资源查询失败"))?;
            if in_runtime_objects {
                return Ok(true);
            }
            let in_promoted_source: bool = c
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM games g JOIN files f ON f.id=g.file_id WHERE g.id=?1 AND f.mime_type=?2)",
                    rusqlite::params![query_game_id, super::runtime::SOURCE_MIME],
                    |r| r.get(0),
                )
                .map_err(|_| ApiError::internal("游戏运行资源查询失败"))?;
            Ok(in_promoted_source)
        })
        .await?;
    if !exists {
        return Err(ApiError::not_found("游戏运行资源不存在"));
    }
    let object_file = s.store.open_object(&key).await.map_err(|error| {
        tracing::error!(%error,%key,"runtime object read failed");
        ApiError::not_found("游戏运行资源不可用，请检查服务端运行对象")
    })?;
    crate::transfer::serve_reader(
        Box::new(object_file.file),
        object_file.size as u64,
        &object,
        "application/octet-stream",
        "inline",
        headers,
    )
    .await
}

async fn library_archive(
    State(s): State<Arc<AppState>>,
    _u: crate::auth::AuthUser,
    Path(id): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (_, file) = crate::modules::luneri::catalog::lookup_short(&s, id).await?;
    if super::runtime::is_source(&file) {
        return Err(ApiError::not_found(
            "此游戏已替换为独立运行资源，不再提供 ZIP",
        ));
    }
    if file.kind != revaro_core::model::FileKind::File {
        return Err(ApiError::not_found("目录游戏通过资源接口读取"));
    }
    if method != Method::HEAD && !headers.contains_key(header::RANGE) {
        return Err(ApiError::bad_request("game resources require HTTP Range"));
    }
    let permit = s
        .share_slots
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::too_many_requests("game resource transfers busy"))?;
    let mut response = crate::modules::files::service::serve_file(s, file, false, headers).await?;
    if method != Method::HEAD && response.status() == StatusCode::OK {
        return Err(ApiError::new(412, "Range was not honored; reload the game"));
    }
    if !response
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"multipart/byteranges"))
    {
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, "application/zip".parse().unwrap());
    }
    let body = std::mem::replace(response.body_mut(), Body::empty());
    *response.body_mut() = crate::transfer::hold_permit(body, permit);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    async fn setup() -> Arc<AppState> {
        let state = crate::router::tests::test_state().await;
        let hash = crate::auth::token_hash("game-test-session");
        state.db.call(move |c| {
            c.execute("INSERT INTO settings(key,value,updated_at) VALUES('admin_username','admin','2026-01-01T00:00:00Z')", [])?;
            c.execute("INSERT INTO sessions(id,token_hash,created_at,expires_at) VALUES('game-test',?1,'2026-01-01T00:00:00Z','2999-01-01T00:00:00Z')", [hash])?;
            for id in ["game1", "game2"] {
                c.execute("INSERT INTO files(id,name,kind,object_key,size,mime_type,status,created_at,updated_at) VALUES(?1,?2,'file',?1,10,'application/zip','ready','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')", rusqlite::params![id,format!("{id}.zip")])?;
            }
            Ok(())
        }).await.unwrap();
        state.store.put("game1", b"0123456789").await.unwrap();
        state.store.put("game2", b"abcdefghij").await.unwrap();
        state
    }

    async fn request(
        state: &Arc<AppState>,
        method: &str,
        uri: &str,
        body: Option<serde_json::Value>,
        cookie: Option<&str>,
        range: Option<&str>,
    ) -> Response {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::ORIGIN, "http://localhost:8080");
        if let Some(cookie) = cookie {
            req = req.header(header::COOKIE, cookie);
        }
        if let Some(range) = range {
            req = req.header(header::RANGE, range);
        }
        if body.is_some() {
            req = req.header(header::CONTENT_TYPE, "application/json");
        }
        crate::router::build(state.clone())
            .oneshot(
                req.body(body.map_or_else(Body::empty, |v| Body::from(v.to_string())))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    async fn json(response: Response) -> serde_json::Value {
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap()
    }

    async fn create(state: &Arc<AppState>, id: &str, slug: &str) -> serde_json::Value {
        let input = serde_json::json!({"share_type":"galgame","engine":"kirikiri2","entry":"dtcn.xp3","custom_slug":slug});
        let response = request(
            state,
            "POST",
            &format!("/api/files/{id}/share"),
            Some(input),
            Some("revaro_session=game-test-session"),
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED);
        json(response).await
    }

    #[tokio::test]
    async fn promoted_kirikiri_share_keeps_save_identity_and_confines_object_access() {
        let state = setup().await;
        let bytes = b"abcDEF";
        let object = revaro_core::keys::sha256_hex(bytes);
        let key = format!(
            "galgame-runtime-v1/{}/{}",
            revaro_core::keys::sha256_hex(b"kiri"),
            object
        );
        state.store.put(&key, bytes).await.unwrap();
        let source = serde_json::json!({"format":1,"engine":"kirikiri2","source_version":"old","version":"v1","legacy_save_space":"revaro-previous",
            "resources":[{"path":"dtcn.xp3","size":3,"sha256":revaro_core::keys::sha256_hex(b"DEF"),"crc":crc32fast::hash(b"DEF"),"object":object,"offset":3,"total":6}]}).to_string();
        let hash = revaro_core::keys::sha256_hex(source.as_bytes());
        state
            .store
            .put("kiri-manifest", source.as_bytes())
            .await
            .unwrap();
        create(&state, "game1", "kiri-share").await;
        state.db.call(move |c| {
            c.execute("INSERT INTO games(id,file_id,name,engine,entry,updated_at,short_id) VALUES('kiri','game1','Kiri','kirikiri2','dtcn.xp3','now','Kiri')", [])?;
            c.execute("INSERT INTO game_runtimes(game_id,status,updated_at) VALUES('kiri','ready','now')", [])?;
            c.execute("INSERT INTO game_runtime_objects(game_id,object_key) VALUES('kiri',?1)", [key])?;
            c.execute("UPDATE files SET object_key='kiri-manifest',mime_type=?1,content_hash=?2,size=?3 WHERE id='game1'", rusqlite::params![super::super::runtime::SOURCE_MIME,hash,source.len() as i64])?;
            Ok(())
        }).await.unwrap();
        let meta =
            json(request(&state, "GET", "/g/kiri-share/manifest", None, None, None).await).await;
        assert_eq!(meta["save_space"], "revaro-previous");
        assert_eq!(meta["directory"], true);
        assert_eq!(meta["entries"][0]["runtime"]["offset"], 3);
        let url = meta["entries"][0]["url"].as_str().unwrap();
        let response = request(&state, "GET", url, None, None, Some("bytes=3-5")).await;
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            response.into_body().collect().await.unwrap().to_bytes(),
            "DEF"
        );
        assert_eq!(
            request(
                &state,
                "GET",
                "/g/kiri-share/archive",
                None,
                None,
                Some("bytes=0-2")
            )
            .await
            .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            request(
                &state,
                "GET",
                &format!("/g/kiri-share/runtime/{}", "f".repeat(64)),
                None,
                None,
                Some("bytes=0-2")
            )
            .await
            .status(),
            StatusCode::NOT_FOUND
        );
        state
            .db
            .call(|c| Ok(c.execute("DELETE FROM shares WHERE token='kiri-share'", [])?))
            .await
            .unwrap();
        assert_eq!(
            request(&state, "GET", url, None, None, Some("bytes=3-5"))
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn promoted_bgi_share_serves_manifest_and_runtime_object() {
        let state = setup().await;
        let bytes = b"bgi-system-data";
        let object = revaro_core::keys::sha256_hex(bytes);
        let key = format!(
            "galgame-runtime-v1/{}/{}",
            revaro_core::keys::sha256_hex(b"bgi-game"),
            object
        );
        state.store.put(&key, bytes).await.unwrap();
        let source = serde_json::json!({
            "format": 1,
            "engine": "bgi",
            "source_version": "bgi-old",
            "version": "v1",
            "legacy_save_space": "revaro-bgi-legacy",
            "resources": [
                {
                    "path": "system.arc",
                    "size": bytes.len(),
                    "sha256": object,
                    "crc": crc32fast::hash(bytes),
                    "object": object,
                    "offset": 0,
                    "total": bytes.len()
                }
            ]
        })
        .to_string();
        let hash = revaro_core::keys::sha256_hex(source.as_bytes());
        state
            .store
            .put("bgi-manifest", source.as_bytes())
            .await
            .unwrap();

        let input = serde_json::json!({
            "share_type": "galgame",
            "engine": "bgi",
            "entry": "system.arc",
            "custom_slug": "bgi-share"
        });
        let response = request(
            &state,
            "POST",
            "/api/files/game1/share",
            Some(input),
            Some("revaro_session=game-test-session"),
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED);

        state.db.call(move |c| {
            c.execute("INSERT INTO games(id,file_id,name,engine,entry,updated_at,short_id) VALUES('bgi-game','game1','Himawari','bgi','system.arc','now','bgiShort')", [])?;
            c.execute("INSERT INTO game_runtimes(game_id,status,updated_at) VALUES('bgi-game','ready','now')", [])?;
            c.execute("INSERT INTO game_runtime_objects(game_id,object_key) VALUES('bgi-game',?1)", [key])?;
            c.execute("UPDATE files SET object_key='bgi-manifest',mime_type=?1,content_hash=?2,size=?3 WHERE id='game1'", rusqlite::params![super::super::runtime::SOURCE_MIME, hash, source.len() as i64])?;
            Ok(())
        }).await.unwrap();

        let meta =
            json(request(&state, "GET", "/g/bgi-share/manifest", None, None, None).await).await;
        assert_eq!(meta["engine"], "bgi");
        assert_eq!(meta["save_space"], "revaro-bgi-legacy");
        assert_eq!(meta["directory"], true);
        assert_eq!(meta["entries"][0]["path"], "system.arc");
        assert_eq!(meta["entries"][0]["offset"], 0);
        assert_eq!(meta["entries"][0]["direct"], true);
        assert_eq!(meta["entries"][0]["etag"], format!("\"{object}\""));

        let url = meta["entries"][0]["url"].as_str().unwrap();
        let resp = request(&state, "GET", url, None, None, Some("bytes=0-3")).await;
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(resp.into_body().collect().await.unwrap().to_bytes(), "bgi-");
    }

    #[tokio::test]
    async fn promoted_source_runs_without_zip_and_keeps_game_and_save_identity() {
        let state = setup().await;
        let bytes = b"scene-config";
        let object = revaro_core::keys::sha256_hex(bytes);
        let key = format!(
            "galgame-runtime-v1/{}/{}",
            revaro_core::keys::sha256_hex(b"promoted"),
            object
        );
        state.store.put(&key, bytes).await.unwrap();
        let source = serde_json::json!({"format":1,"engine":"siglus","source_version":"old-zip","version":"prepared-v1","legacy_save_space":"revaro-original",
            "resources":[{"path":"Scene.pck","size":5,"sha256":revaro_core::keys::sha256_hex(b"scene"),"crc":crc32fast::hash(b"scene"),"object":object,"offset":0,"total":12},
                         {"path":"Gameexe.dat","size":7,"sha256":revaro_core::keys::sha256_hex(b"-config"),"crc":crc32fast::hash(b"-config"),"object":object,"offset":5,"total":12}]}).to_string();
        let hash = revaro_core::keys::sha256_hex(source.as_bytes());
        state
            .store
            .put("promoted-manifest", source.as_bytes())
            .await
            .unwrap();
        state.db.call(move |c| {
            c.execute("INSERT INTO games(id,file_id,name,engine,entry,updated_at,short_id) VALUES('promoted','game1','Promoted','siglus','Scene.pck','2026-01-01T00:00:00Z','Promoted')", [])?;
            c.execute("INSERT INTO game_runtimes(game_id,status,manifest,updated_at) VALUES('promoted','ready','corrupt disposable cache','2026-01-01T00:00:00Z')", [])?;
            c.execute("INSERT INTO game_runtime_objects(game_id,object_key) VALUES('promoted',?1)", [key])?;
            c.execute("INSERT INTO game_saves(game_id,owner,path,object_key,size,etag,content_hash,revision,created_at,updated_at) VALUES('promoted','admin','save/slot','private-slot',4,'keep','keep',7,'now','now')", [])?;
            c.execute("UPDATE files SET name='game1.rvgame',object_key='promoted-manifest',mime_type=?1,content_hash=?2,size=?3 WHERE id='game1'", rusqlite::params![super::super::runtime::SOURCE_MIME, hash, source.len() as i64])?;
            Ok(())
        }).await.unwrap();
        state.store.delete("game1").await.unwrap();
        let cookie = Some("revaro_session=game-test-session");
        let index =
            json(request(&state, "GET", "/p/Promoted/index", None, cookie, None).await).await;
        assert_eq!(index["runtime_only"], true);
        assert_eq!(index["legacy_save_space"], "revaro-original");
        assert_eq!(index["cloud_saves"], true);
        assert_eq!(index["game_id"], "promoted");
        assert_eq!(index["archive"], serde_json::Value::Null);
        assert_eq!(index["entries"].as_array().unwrap().len(), 2);
        assert!(index["entries"][0].get("fallback").is_none());
        let url = index["entries"][1]["url"].as_str().unwrap();
        let resource = request(&state, "GET", url, None, cookie, Some("bytes=5-11")).await;
        assert_eq!(resource.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(resource.headers()[header::CONTENT_RANGE], "bytes 5-11/12");
        assert_eq!(
            &resource.into_body().collect().await.unwrap().to_bytes()[..],
            b"-config"
        );
        assert_eq!(
            request(&state, "GET", url, None, None, Some("bytes=0-4"))
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            request(
                &state,
                "GET",
                "/p/Promoted/archive",
                None,
                cookie,
                Some("bytes=0-4")
            )
            .await
            .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            request(
                &state,
                "POST",
                "/api/library/games/promoted/runtime",
                None,
                cookie,
                None
            )
            .await
            .status(),
            StatusCode::CONFLICT
        );
        let source_info = json(
            request(
                &state,
                "GET",
                "/api/library/games/source/game1",
                None,
                cookie,
                None,
            )
            .await,
        )
        .await;
        assert!(
            source_info["entries"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("Scene.pck"))
        );
        state
            .db
            .call(|c| {
                assert_eq!(
                    c.query_row(
                        "SELECT revision FROM game_saves WHERE game_id='promoted'",
                        [],
                        |r| r.get::<_, i64>(0)
                    )?,
                    7
                );
                assert_eq!(
                    c.query_row("SELECT file_id FROM games WHERE id='promoted'", [], |r| {
                        r.get::<_, String>(0)
                    })?,
                    "game1"
                );
                Ok(())
            })
            .await
            .unwrap();
        state
            .store
            .put("promoted-manifest", b"broken")
            .await
            .unwrap();
        assert_eq!(
            request(&state, "GET", "/p/Promoted/index", None, cookie, None)
                .await
                .status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[tokio::test]
    async fn promoted_siglus_falls_back_to_flat_sha256_objects_and_serves_gameexe() {
        let state = setup().await;
        let exe_bytes = b"siglus-gameexe-data";
        let exe_sha = revaro_core::keys::sha256_hex(exe_bytes);
        let scene_bytes = b"siglus-scene-data";
        let scene_sha = revaro_core::keys::sha256_hex(scene_bytes);
        let missing_block = "f".repeat(64);

        let game_id = "einstein";
        let game_hash = revaro_core::keys::sha256_hex(game_id.as_bytes());

        // Put individual objects under their sha256 (flat files), NOT under missing_block
        state
            .store
            .put(
                &format!("galgame-runtime-v1/{game_hash}/{exe_sha}"),
                exe_bytes,
            )
            .await
            .unwrap();
        state
            .store
            .put(
                &format!("galgame-runtime-v1/{game_hash}/{scene_sha}"),
                scene_bytes,
            )
            .await
            .unwrap();

        let source = serde_json::json!({
            "format": 1,
            "engine": "siglus",
            "source_version": "v1",
            "version": "v1",
            "legacy_save_space": "revaro-einstein",
            "resources": [
                {
                    "path": "Gameexe.dat",
                    "size": exe_bytes.len(),
                    "sha256": exe_sha,
                    "crc": crc32fast::hash(exe_bytes),
                    "object": missing_block,
                    "offset": 0,
                    "total": 1000000
                },
                {
                    "path": "Scene.pck",
                    "size": scene_bytes.len(),
                    "sha256": scene_sha,
                    "crc": crc32fast::hash(scene_bytes),
                    "object": scene_sha,
                    "offset": 0,
                    "total": scene_bytes.len()
                }
            ]
        })
        .to_string();
        let hash = revaro_core::keys::sha256_hex(source.as_bytes());
        state
            .store
            .put("einstein-manifest", source.as_bytes())
            .await
            .unwrap();

        state
            .db
            .call(move |c| {
                c.execute(
                    "INSERT INTO games(id,file_id,name,engine,entry,updated_at,short_id) VALUES('einstein','game1','Einstein','siglus','Scene.pck','now','einstShort')",
                    [],
                )?;
                // NOTE: game_runtime_objects is deliberately NOT populated to verify promoted source authorization
                c.execute(
                    "UPDATE files SET name='einstein.rvgame',object_key='einstein-manifest',mime_type=?1,content_hash=?2,size=?3 WHERE id='game1'",
                    rusqlite::params![super::super::runtime::SOURCE_MIME, hash, source.len() as i64],
                )?;
                Ok(())
            })
            .await
            .unwrap();

        let cookie = Some("revaro_session=game-test-session");
        let index =
            json(request(&state, "GET", "/p/einstShort/index", None, cookie, None).await).await;
        assert_eq!(index["engine"], "siglus");
        assert_eq!(index["startup"][0], "Gameexe.dat");
        assert_eq!(index["startup"][1], "Scene.pck");

        // Verify Gameexe.dat was resolved from missing_block to exe_sha
        let entries = index["entries"].as_array().unwrap();
        let gameexe = entries.iter().find(|e| e["path"] == "Gameexe.dat").unwrap();
        assert_eq!(gameexe["offset"], 0);
        assert_eq!(gameexe["total"], exe_bytes.len());
        assert_eq!(gameexe["packed"], exe_bytes.len());
        assert_eq!(gameexe["etag"], format!("\"{exe_sha}\""));
        let exe_url = gameexe["url"].as_str().unwrap();
        assert!(exe_url.ends_with(&exe_sha));

        // Test fetching Gameexe.dat via synchronous Range read
        let range_header = format!("bytes=0-{}", exe_bytes.len() - 1);
        let resp = request(&state, "GET", exe_url, None, cookie, Some(&range_header)).await;
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            resp.headers()[header::CONTENT_RANGE],
            format!("bytes 0-{}/{}", exe_bytes.len() - 1, exe_bytes.len())
        );
        assert_eq!(
            resp.into_body().collect().await.unwrap().to_bytes(),
            &exe_bytes[..]
        );

        // Also test public share route for Siglus
        state
            .db
            .call(|c| {
                c.execute(
                    "INSERT INTO shares(file_id,token,created_at,share_type,engine,entry) VALUES('game1','einstein-share','now','galgame','siglus','Scene.pck')",
                    [],
                )?;
                Ok(())
            })
            .await
            .unwrap();

        let manifest = json(
            request(
                &state,
                "GET",
                "/g/einstein-share/manifest",
                None,
                None,
                None,
            )
            .await,
        )
        .await;
        assert_eq!(manifest["engine"], "siglus");
        assert_eq!(manifest["startup"][0], "Gameexe.dat");
        let share_entries = manifest["entries"].as_array().unwrap();
        let share_gameexe = share_entries
            .iter()
            .find(|e| e["path"] == "Gameexe.dat")
            .unwrap();
        let share_exe_url = share_gameexe["url"].as_str().unwrap();
        assert!(share_exe_url.ends_with(&exe_sha));

        let share_stream = request(
            &state,
            "GET",
            share_exe_url,
            None,
            None,
            Some(&range_header),
        )
        .await;
        assert_eq!(share_stream.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            share_stream.into_body().collect().await.unwrap().to_bytes(),
            &exe_bytes[..]
        );
    }

    #[tokio::test]
    async fn resource_version_changes_with_bytes_and_survives_renaming() {
        let state = setup().await;
        let mut file = state
            .db
            .call_api(|c| {
                crate::modules::files::service::lookup_file(c, "game1")
                    .map_err(|_| revaro_core::ApiError::internal("test file"))
            })
            .await
            .unwrap();
        let original = resource_version(&file);
        file.name = "renamed.zip".to_owned();
        assert_eq!(resource_version(&file), original);
        file.etag = "replacement".to_owned();
        assert_ne!(resource_version(&file), original);
        let replaced = resource_version(&file);
        file.object_key = "different-object".to_owned();
        assert_ne!(resource_version(&file), replaced);
    }

    #[tokio::test]
    async fn ranges_head_expiry_revocation_and_normal_share_remain_separate() {
        let state = setup().await;
        let status = create(&state, "game1", "play").await;
        assert_eq!(status["url"], "http://localhost:8080/g/play");
        assert_eq!(status["engine"], "kirikiri2");
        let manifest = request(&state, "GET", "/g/play/manifest", None, None, None).await;
        let save_space = json(manifest).await["save_space"].clone();
        let head = request(&state, "HEAD", "/g/play/archive", None, None, None).await;
        assert_eq!(head.status(), StatusCode::OK);
        assert_eq!(head.headers()[header::CONTENT_LENGTH], "10");
        assert_eq!(head.headers()[header::ACCEPT_RANGES], "bytes");
        assert_eq!(
            head.headers()["cross-origin-embedder-policy"],
            "require-corp"
        );
        assert_eq!(head.headers()[header::CACHE_CONTROL], "no-store");
        let etag = head.headers()[header::ETAG].clone();
        assert!(
            head.into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .is_empty()
        );
        let range = request(
            &state,
            "GET",
            "/g/play/archive",
            None,
            None,
            Some("bytes=2-5"),
        )
        .await;
        assert_eq!(range.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(range.headers()[header::CONTENT_RANGE], "bytes 2-5/10");
        assert_eq!(range.headers()[header::ETAG], etag);
        assert_eq!(
            range.into_body().collect().await.unwrap().to_bytes(),
            "2345"
        );
        let multi = request(
            &state,
            "GET",
            "/g/play/archive",
            None,
            None,
            Some("bytes=0-1,8-9"),
        )
        .await;
        assert_eq!(multi.status(), StatusCode::PARTIAL_CONTENT);
        assert!(
            multi.headers()[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("multipart/byteranges; boundary=")
        );
        let multipart = multi.into_body().collect().await.unwrap().to_bytes();
        assert!(String::from_utf8_lossy(&multipart).contains("bytes 0-1/10"));
        assert!(String::from_utf8_lossy(&multipart).contains("bytes 8-9/10"));
        let stale = crate::router::build(state.clone())
            .oneshot(
                Request::builder()
                    .uri("/g/play/archive")
                    .header(header::RANGE, "bytes=0-1")
                    .header(header::IF_RANGE, "\"stale\"")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(stale.status(), StatusCode::PRECONDITION_FAILED);
        let suffix = request(
            &state,
            "GET",
            "/g/play/archive",
            None,
            None,
            Some("bytes=-2"),
        )
        .await;
        assert_eq!(suffix.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(suffix.into_body().collect().await.unwrap().to_bytes(), "89");
        assert_eq!(
            request(
                &state,
                "GET",
                "/g/play/archive",
                None,
                None,
                Some("bytes=99-")
            )
            .await
            .status(),
            StatusCode::RANGE_NOT_SATISFIABLE
        );
        assert_eq!(
            request(&state, "GET", "/g/play/archive", None, None, None)
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            request(
                &state,
                "GET",
                "/g/play/archive",
                None,
                None,
                Some("items=1-2")
            )
            .await
            .status(),
            StatusCode::PRECONDITION_FAILED
        );
        assert_eq!(
            request(&state, "GET", "/s/play", None, None, None)
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        create(&state, "game1", "renewed").await;
        assert_eq!(
            request(&state, "HEAD", "/g/play/archive", None, None, None)
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            json(request(&state, "GET", "/g/renewed/manifest", None, None, None).await).await["save_space"],
            save_space
        );
        create(&state, "game2", "other").await;
        assert_ne!(
            json(request(&state, "GET", "/g/other/manifest", None, None, None).await).await["save_space"],
            save_space
        );
        state
            .db
            .call(|c| {
                c.execute(
                    "UPDATE shares SET expires_at='2000-01-01T00:00:00Z' WHERE file_id='game1'",
                    [],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(
            request(&state, "HEAD", "/g/renewed/archive", None, None, None)
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        state
            .db
            .call(|c| {
                c.execute(
                    "UPDATE files SET deleted_at='2026-01-01T00:00:00Z' WHERE id='game2'",
                    [],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(
            request(&state, "GET", "/g/other/manifest", None, None, None)
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        assert!(
            !request(&state, "GET", "/healthz", None, None, None)
                .await
                .headers()
                .contains_key("cross-origin-opener-policy")
        );
    }

    #[tokio::test]
    async fn siglus_config_survives_link_rotation_and_clears_explicitly() {
        let state = setup().await;
        let cookie = Some("revaro_session=game-test-session");
        let configuration = "key = [0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15]";
        let input = serde_json::json!({"share_type":"galgame","engine":"siglus","entry":"scene.chs","custom_slug":"siglus-config","key_config":configuration});
        let created = request(
            &state,
            "POST",
            "/api/files/game1/share",
            Some(input),
            cookie,
            None,
        )
        .await;
        assert_eq!(created.status(), StatusCode::CREATED);
        assert_eq!(json(created).await["key_config"], configuration);
        assert_eq!(
            json(request(&state, "GET", "/g/siglus-config/manifest", None, None, None).await).await
                ["key_config"],
            configuration
        );
        assert_eq!(
            json(request(&state, "GET", "/api/files/game1/share", None, cookie, None).await).await
                ["key_config"],
            configuration
        );
        let shares = json(request(&state, "GET", "/api/shares", None, cookie, None).await).await;
        assert_eq!(shares[0]["key_config"], configuration);

        // Older clients may rotate a link without sending the new optional field.
        let rotate = serde_json::json!({"share_type":"galgame","engine":"siglus","entry":"scene.chs","custom_slug":"siglus-renewed"});
        assert_eq!(
            request(
                &state,
                "POST",
                "/api/files/game1/share",
                Some(rotate.clone()),
                cookie,
                None
            )
            .await
            .status(),
            StatusCode::CREATED
        );
        assert_eq!(
            request(&state, "GET", "/g/siglus-config/manifest", None, None, None)
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            json(
                request(
                    &state,
                    "GET",
                    "/g/siglus-renewed/manifest",
                    None,
                    None,
                    None
                )
                .await
            )
            .await["key_config"],
            configuration
        );
        let mut clear = rotate.clone();
        clear["key_config"] = serde_json::json!("");
        assert_eq!(
            request(
                &state,
                "POST",
                "/api/files/game1/share",
                Some(clear),
                cookie,
                None
            )
            .await
            .status(),
            StatusCode::CREATED
        );
        assert!(
            json(
                request(
                    &state,
                    "GET",
                    "/g/siglus-renewed/manifest",
                    None,
                    None,
                    None
                )
                .await
            )
            .await["key_config"]
                .is_null()
        );
        for invalid in ["x".repeat(16385), "bad\0config".to_owned()] {
            let mut input = rotate.clone();
            input["key_config"] = serde_json::json!(invalid);
            assert_eq!(
                request(
                    &state,
                    "POST",
                    "/api/files/game1/share",
                    Some(input),
                    cookie,
                    None
                )
                .await
                .status(),
                StatusCode::BAD_REQUEST
            );
        }
        let wrong_engine = serde_json::json!({"share_type":"galgame","engine":"kirikiri2","entry":"data.xp3","key_config":configuration});
        assert_eq!(
            request(
                &state,
                "POST",
                "/api/files/game1/share",
                Some(wrong_engine),
                cookie,
                None
            )
            .await
            .status(),
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn invalid_settings_and_missing_assets_fail_without_spa_fallback() {
        let state = setup().await;
        for entry in [
            "../data.xp3",
            "/data.xp3",
            "a//b.xp3",
            "a\\b.xp3",
            "https://host/a.xp3",
            "script.tjs",
            "",
        ] {
            assert!(validate_entry(entry).is_err(), "{entry}");
        }
        assert!(validate_entry("日本語/data.xp3").is_ok());
        for input in [
            serde_json::json!({"share_type":"galgame","engine":"renpy","entry":"data.xp3"}),
            serde_json::json!({"share_type":"galgame","engine":"kirikiri2"}),
            serde_json::json!({"share_type":"unknown"}),
        ] {
            assert_eq!(
                request(
                    &state,
                    "POST",
                    "/api/files/game1/share",
                    Some(input),
                    Some("revaro_session=game-test-session"),
                    None
                )
                .await
                .status(),
                StatusCode::BAD_REQUEST
            );
        }
        let siglus = request(
            &state,
            "POST",
            "/api/files/game1/share",
            Some(serde_json::json!({"share_type":"galgame","engine":"siglus","entry":"Scene.pck","custom_slug":"siglus"})),
            Some("revaro_session=game-test-session"),
            None,
        ).await;
        assert_eq!(siglus.status(), StatusCode::CREATED);
        let siglus_status = json(siglus).await;
        assert_eq!(siglus_status["engine"], "siglus");
        assert_eq!(
            json(request(&state, "GET", "/g/siglus/manifest", None, None, None).await).await["engine"],
            "siglus"
        );
        assert_eq!(request(&state,"POST","/api/files/game1/share",Some(serde_json::json!({"share_type":"galgame","engine":"kirikiri2","entry":"data.xp3"})),None,None).await.status(),StatusCode::UNAUTHORIZED);
        assert_eq!(
            request(
                &state,
                "GET",
                "/galgame/kirikiri2/missing.js",
                None,
                None,
                None
            )
            .await
            .status(),
            StatusCode::NOT_FOUND
        );
        for asset in [
            "/galgame/kirikiri2/index.wasm",
            "/galgame/siglus/renderer.js",
            "/galgame/siglus/resource-worker.js",
            "/galgame/siglus/CPAL-LICENSE.txt",
            "/galgame/bgi/player.js",
            "/galgame/bgi/worker.js",
            "/galgame/bgi/pkg/ethornell_web_bg.wasm",
            "/galgame/upscale/presentation.js",
            "/galgame/upscale/presentation.css",
            "/galgame/upscale/sr.js",
            "/galgame/upscale/cunny/fast.js",
            "/galgame/upscale/cunny/4x16.js",
            "/galgame/upscale/cunny/convert.py",
            "/galgame/upscale/cunny/CuNNy-fast-NVL.hlsl",
            "/galgame/upscale/cunny/CuNNy-4x16-NVL.hlsl",
            "/galgame/upscale/cunny/SOURCE.md",
            "/galgame/upscale/cunny/COPYING",
            "/galgame/upscale/cunny/COPYING.LESSER",
        ] {
            // Known assets pass the allowlist even when the bundle is absent.
            assert_eq!(
                request(&state, "GET", asset, None, None, None)
                    .await
                    .status(),
                StatusCode::SERVICE_UNAVAILABLE,
                "{asset}"
            );
        }
        assert_eq!(
            request(&state, "GET", "/g/missing/manifest", None, None, None)
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
    }
}
