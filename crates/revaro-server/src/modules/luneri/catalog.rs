//! Authenticated, manual game catalog. Only metadata and derived covers are stored.
use crate::{auth::AuthUser, auth_routes::JsonBody, state::AppState};
use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, State},
    response::Response,
    routing::get,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use http::{StatusCode, header};
use revaro_core::{
    ApiError,
    luneri::{Game, GameSource, SaveGame},
    model::{File, FileKind, FileStatus},
};
use rusqlite::{OptionalExtension, params};
use std::{io::Cursor, sync::Arc};

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/library/games", get(list).post(create))
        .route("/library/games/source/{id}", get(inspect))
        .route(
            "/library/games/{id}",
            axum::routing::put(update).delete(remove),
        )
        .route("/library/games/{id}/cover", get(cover))
        .route("/library/games/{id}/resources/{file_id}", get(resource))
        .layer(axum::extract::DefaultBodyLimit::max(12 << 20))
}
fn db(e: rusqlite::Error) -> ApiError {
    tracing::error!(%e, "game library query failed");
    ApiError::internal("游戏库数据库操作失败")
}
fn scan(r: &rusqlite::Row<'_>) -> rusqlite::Result<Game> {
    Ok(Game {
        id: r.get(0)?,
        file_id: r.get(1)?,
        name: r.get(2)?,
        engine: r.get(3)?,
        entry: r.get(4)?,
        key_config: r.get(5)?,
        has_cover: r.get(6)?,
        updated_at: r.get(7)?,
        source_name: r.get(8)?,
        directory: r.get(9)?,
        available: r.get(10)?,
        short_id: r.get(11)?,
        last_opened: r
            .get::<_, Option<String>>(12)?
            .and_then(|value| revaro_core::Timestamp::parse(&value).ok()),
        runtime_error: r.get(16)?,
        runtime_status: r.get(13)?,
        runtime_completed: r.get::<_, Option<i64>>(14)?.map(|v| v as u64),
        runtime_total: r.get::<_, Option<i64>>(15)?.map(|v| v as u64),
    })
}
const SELECT: &str = "SELECT g.id,g.file_id,g.name,g.engine,g.entry,g.key_config,g.cover IS NOT NULL,g.updated_at,f.name,f.kind='directory',f.deleted_at IS NULL AND f.status='ready',g.short_id,(SELECT last_opened FROM library_state WHERE file_id=g.file_id),
(SELECT status FROM game_runtimes WHERE game_id=g.id),
(SELECT completed FROM game_runtimes WHERE game_id=g.id),
(SELECT total FROM game_runtimes WHERE game_id=g.id),
(SELECT error FROM game_runtimes WHERE game_id=g.id) FROM games g JOIN files f ON f.id=g.file_id";
#[derive(Default, serde::Deserialize)]
struct ListOptions {
    #[serde(default)]
    recent: bool,
}
async fn list(
    State(s): State<Arc<AppState>>,
    Query(options): Query<ListOptions>,
    _u: AuthUser,
) -> Result<Json<Vec<Game>>, ApiError> {
    s.db.call_api(move |c| {
        let order = if options.recent {
            " WHERE f.deleted_at IS NULL AND f.status='ready' AND (SELECT last_opened FROM library_state WHERE file_id=g.file_id) IS NOT NULL ORDER BY (SELECT revaro_timestamp(last_opened) FROM library_state WHERE file_id=g.file_id) DESC,g.id"
        } else {
            " ORDER BY g.name COLLATE NOCASE,g.id"
        };
        c.prepare(&format!("{SELECT}{order}"))
            .map_err(db)?
            .query_map([], scan)
            .map_err(db)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db)
    })
    .await
    .map(Json)
}
pub(crate) async fn lookup(s: &AppState, id: &str) -> Result<(Game, File), ApiError> {
    lookup_by(s, id, false).await
}
pub(crate) async fn lookup_short(s: &AppState, id: &str) -> Result<(Game, File), ApiError> {
    if !crate::modules::luneri::ids::valid_short_id(id) {
        return Err(ApiError::not_found("游戏不存在"));
    }
    lookup_by(s, id, true).await
}
async fn lookup_by(s: &AppState, id: &str, short: bool) -> Result<(Game, File), ApiError> {
    let id = id.to_owned();
    s.db.call_api(move |c| {
        let column = if short { "short_id" } else { "id" };
        let game = c
            .query_row(&format!("{SELECT} WHERE g.{column}=?1"), [id], scan)
            .optional()
            .map_err(db)?
            .ok_or_else(|| ApiError::not_found("游戏不存在"))?;
        let file = crate::modules::files::service::lookup_file(c, &game.file_id)
            .map_err(|_| ApiError::not_found("游戏源文件不可用，请在游戏库中重新关联"))?;
        if file.status != FileStatus::Ready {
            return Err(ApiError::conflict("游戏源文件尚未就绪"));
        }
        Ok((game, file))
    })
    .await
}
pub(crate) async fn directory_files(
    s: &AppState,
    id: &str,
) -> Result<Vec<(String, File)>, ApiError> {
    let id = id.to_owned();
    s.db.call_api(move |c| {
        let mut files=Vec::new();
        let mut pending=vec![(id,String::new(),0)];
        let mut count=0;
        while let Some((parent,prefix,depth))=pending.pop() {
            if depth>128 {return Err(ApiError::bad_request("游戏目录层级过深"));}
            let mut q=c.prepare(&format!("SELECT {} FROM files WHERE parent_id=?1 AND deleted_at IS NULL ORDER BY name,id LIMIT 65537",crate::modules::files::service::FILE_COLUMNS)).map_err(db)?;
            let children=q.query_map([parent],crate::modules::files::service::scan_file).map_err(db)?;
            for child in children {
                count+=1;if count>65536 {return Err(ApiError::payload_too_large("游戏目录最多 65536 个条目"));}
                let f=child.map_err(db)?;
                if f.status!=FileStatus::Ready {return Err(ApiError::conflict("游戏目录仍有未就绪的文件"));}
                if f.name.contains(['/', '\\', '\0']) || matches!(f.name.as_str(),"."|".."|"") {return Err(ApiError::bad_request("无效的游戏资源路径"));}
                let path=format!("{prefix}{}",f.name);
                if f.kind==FileKind::Directory {pending.push((f.id,format!("{path}/"),depth+1));}else{files.push((path,f));}
            }
        }
        Ok(files)
    }).await
}
async fn source(s: &Arc<AppState>, id: String) -> Result<(File, Vec<String>), ApiError> {
    let f =
        s.db.call_api(move |c| {
            crate::modules::files::service::lookup_file(c, &id)
                .map_err(|_| ApiError::not_found("游戏源文件不存在"))
        })
        .await?;
    if f.id == revaro_core::ids::ROOT_ID || f.status != FileStatus::Ready {
        return Err(ApiError::bad_request("请选择已就绪的 ZIP 或游戏目录"));
    }
    let names = if super::runtime::is_source(&f) {
        super::runtime::read_source(s, &f)
            .await?
            .resources
            .into_iter()
            .map(|r| r.path)
            .collect()
    } else if f.kind == FileKind::Directory {
        directory_files(s, &f.id)
            .await?
            .into_iter()
            .map(|(p, _)| p)
            .collect()
    } else if f.name.to_ascii_lowercase().ends_with(".zip") {
        crate::modules::luneri::entries::archive_index(s, &f)
            .await?
            .into_iter()
            .map(|e| e.path)
            .collect()
    } else if f.name.to_ascii_lowercase().ends_with(".7z") {
        super::runtime::seven_names(s, &f).await?
    } else {
        return Err(ApiError::bad_request("请选择 ZIP、7z 或游戏目录"));
    };
    Ok((f, names))
}
async fn inspect(
    State(s): State<Arc<AppState>>,
    _u: AuthUser,
    Path(id): Path<String>,
) -> Result<Json<GameSource>, ApiError> {
    let (f, names) = source(&s, id).await?;
    let entries = names
        .into_iter()
        .filter(|p| {
            revaro_core::luneri::engines::ENGINES
                .iter()
                .any(|adapter| adapter.accepts(p))
        })
        .collect();
    Ok(Json(GameSource {
        name: f.name,
        entries,
    }))
}
async fn create(
    State(s): State<Arc<AppState>>,
    _u: AuthUser,
    JsonBody(input): JsonBody<SaveGame>,
) -> Result<Json<Game>, ApiError> {
    save(s, crate::ids::new_id(), input, false).await
}
async fn update(
    State(s): State<Arc<AppState>>,
    _u: AuthUser,
    Path(id): Path<String>,
    JsonBody(input): JsonBody<SaveGame>,
) -> Result<Json<Game>, ApiError> {
    save(s, id, input, true).await
}
async fn save(
    s: Arc<AppState>,
    id: String,
    mut input: SaveGame,
    editing: bool,
) -> Result<Json<Game>, ApiError> {
    input.name = input.name.trim().to_owned();
    if input.name.is_empty()
        || input.name.len() > 240
        || input.name.chars().any(char::is_control)
        || input.file_id.len() > 128
    {
        return Err(ApiError::bad_request("请输入不超过 240 字节的游戏名称"));
    }
    revaro_core::luneri::sharing::validate_entry_for_engine(&input.engine, &input.entry)?;
    if input.key_config.as_ref().is_some_and(|v| {
        !revaro_core::luneri::engines::find(&input.engine)
            .is_some_and(|adapter| adapter.accepts_key_config(v))
    }) {
        return Err(ApiError::bad_request(
            "key.toml 仅适用于 Siglus，最多 16 KiB",
        ));
    }
    let previous = if editing {
        let key = id.clone();
        Some(
            s.db.call_api(move |c| {
                c.query_row("SELECT file_id FROM games WHERE id=?1", [key], |r| {
                    r.get::<_, String>(0)
                })
                .optional()
                .map_err(db)?
                .ok_or_else(|| ApiError::not_found("游戏不存在"))
            })
            .await?,
        )
    } else {
        None
    };
    let (file, names) = source(&s, input.file_id.clone()).await?;
    if super::runtime::is_source(&file) && previous.as_ref() != Some(&input.file_id) {
        return Err(ApiError::conflict(
            "独立运行资源已绑定原游戏，请编辑现有游戏",
        ));
    }
    if !names.iter().any(|n| n == &input.entry) {
        return Err(ApiError::bad_request("所选入口不存在于游戏源文件中"));
    }
    let replace_cover =
        input.cover.is_some() || input.reset_cover || previous.as_ref() != Some(&input.file_id);
    let cover = if let Some(data) = input.cover {
        if data.len() > 12 << 20 {
            return Err(ApiError::payload_too_large("封面最大 8 MiB"));
        }
        let (_, encoded) = data
            .split_once(",")
            .filter(|(head, _)| head.starts_with("data:image/") && head.ends_with(";base64"))
            .ok_or_else(|| ApiError::bad_request("无效的封面图片"))?;
        let bytes = STANDARD
            .decode(encoded)
            .map_err(|_| ApiError::bad_request("无效的封面图片"))?;
        Some(normalize_cover(bytes).await?)
    } else if replace_cover {
        auto_cover(&s, &file).await.unwrap_or_else(|e| {
            tracing::warn!(%e,"automatic game cover unavailable");
            None
        })
    } else {
        None
    };
    let key = id.clone();
    let result = s.db.call_api(move |c| {
        // Recheck the live source inside the write transaction.
        let tx=c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(db)?;
        let live=crate::modules::files::service::lookup_file(&tx,&input.file_id).map_err(|_|ApiError::not_found("游戏源文件不存在"))?;
        if live.status!=FileStatus::Ready {return Err(ApiError::conflict("游戏源文件尚未就绪"));}
        let now=revaro_core::Timestamp::now().to_rfc3339();
        if editing {
            let changed=tx.execute("UPDATE games SET file_id=?2,name=?3,engine=?4,entry=?5,key_config=?6,cover=CASE WHEN ?9 THEN ?7 ELSE cover END,updated_at=?8 WHERE id=?1",params![key,input.file_id,input.name,input.engine,input.entry,input.key_config,cover,now,replace_cover]).map_err(db)?;
            if changed==0 {return Err(ApiError::not_found("游戏不存在"));}
        } else {
            let short_id = crate::modules::luneri::ids::allocate(&tx).map_err(db)?;
            tx.execute("INSERT INTO games(id,file_id,name,engine,entry,key_config,cover,updated_at,short_id) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",params![key,input.file_id,input.name,input.engine,input.entry,input.key_config,cover,now,short_id]).map_err(db)?;
        }
        let result=tx.query_row(&format!("{SELECT} WHERE g.id=?1"),[key],scan).map_err(db)?;
        tx.commit().map_err(db)?;
        Ok(Json(result))
    }).await?;
    if matches!(
        result.0.engine.as_str(),
        "siglus" | "kirikiri2" | "bgi" | "catsystem2"
    ) && super::runtime::manifest(&s, &id, &file)
        .await
        .unwrap_or(None)
        .is_none()
    {
        super::runtime::enqueue(&s, &id).await?;
    }
    Ok(result)
}
async fn remove(
    State(s): State<Arc<AppState>>,
    _u: AuthUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    // Remove the metadata first. Save rows have cleanup triggers, so an object
    // storage outage cannot make a deleted game point at missing progress.
    let deleted =
        s.db.call_api({
            let key = id.clone();
            move |c| {
                let count = c
                    .execute("DELETE FROM games WHERE id=?1", [key])
                    .map_err(db)?;
                Ok(count)
            }
        })
        .await?;
    if deleted > 0
        && let Err(error) = crate::modules::luneri::saves::purge_game_saves(&s, &id).await
    {
        tracing::error!(%error, game_id = %id, "game save purge deferred to cleanup queue");
    }
    Ok(StatusCode::NO_CONTENT)
}
async fn cover(
    State(s): State<Arc<AppState>>,
    _u: AuthUser,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let bytes =
        s.db.call_api(move |c| {
            c.query_row("SELECT cover FROM games WHERE id=?1", [id], |r| {
                r.get::<_, Option<Vec<u8>>>(0)
            })
            .optional()
            .map_err(db)?
            .flatten()
            .ok_or_else(|| ApiError::not_found("暂无封面"))
        })
        .await?;
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, "image/jpeg")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(bytes))
        .unwrap())
}
async fn resource(
    State(s): State<Arc<AppState>>,
    _u: AuthUser,
    Path((id, file_id)): Path<(String, String)>,
    headers: http::HeaderMap,
) -> Result<Response, ApiError> {
    let (_, root) = lookup(&s, &id).await?;
    if root.kind != FileKind::Directory {
        return Err(ApiError::not_found("游戏资源不存在"));
    }
    let file=s.db.call_api(move |c| {
        let file=crate::modules::files::service::lookup_file(c,&file_id).map_err(|_|ApiError::not_found("游戏资源不存在"))?;
        if file.kind!=FileKind::File || file.status!=FileStatus::Ready {return Err(ApiError::not_found("游戏资源不存在"));}
        let belongs:bool=c.query_row("WITH RECURSIVE parents(id,parent_id,depth) AS (SELECT id,parent_id,0 FROM files WHERE id=?1 AND deleted_at IS NULL AND status='ready' UNION ALL SELECT f.id,f.parent_id,p.depth+1 FROM files f JOIN parents p ON f.id=p.parent_id WHERE f.deleted_at IS NULL AND f.status='ready' AND p.depth<128) SELECT EXISTS(SELECT 1 FROM parents WHERE id=?2)",params![file_id,root.id],|r|r.get(0)).map_err(db)?;
        if !belongs {return Err(ApiError::not_found("游戏资源不存在"));}
        Ok(file)
    }).await?;
    crate::modules::files::service::serve_file(s, file, false, headers).await
}
fn cover_rank(path: &str) -> Option<(usize, usize, String)> {
    let lower = path.to_ascii_lowercase();
    if ![".jpg", ".jpeg", ".png", ".webp"]
        .iter()
        .any(|s| lower.ends_with(s))
    {
        return None;
    }
    let name = lower
        .rsplit('/')
        .next()
        .unwrap_or(&lower)
        .split('.')
        .next()
        .unwrap_or("");
    let score = match name {
        "cover" => 0,
        "folder" | "front" | "jacket" => 1,
        "title" | "banner" => 2,
        _ => 3,
    };
    Some((score, lower.matches('/').count(), lower))
}
async fn auto_cover(s: &Arc<AppState>, file: &File) -> Result<Option<Vec<u8>>, ApiError> {
    let data = if file.kind == FileKind::Directory {
        let mut files = directory_files(s, &file.id).await?;
        files.retain(|(p, f)| cover_rank(p).is_some() && f.size <= 8 << 20);
        files.sort_by_key(|(p, _)| cover_rank(p));
        if let Some((_, f)) = files.first() {
            let mut obj = s
                .files
                .open(&f.object_key)
                .await
                .map_err(|_| ApiError::not_found("封面不存在"))?;
            let mut bytes = Vec::new();
            tokio::io::AsyncReadExt::read_to_end(
                &mut tokio::io::AsyncReadExt::take(&mut obj.reader, 8 << 20),
                &mut bytes,
            )
            .await
            .map_err(|_| ApiError::bad_request("封面读取失败"))?;
            Some(bytes)
        } else {
            None
        }
    } else {
        crate::modules::luneri::entries::cover_bytes(s, file).await?
    };
    match data {
        Some(data) => normalize_cover(data).await.map(Some),
        None => Ok(None),
    }
}
async fn normalize_cover(data: Vec<u8>) -> Result<Vec<u8>, ApiError> {
    tokio::task::spawn_blocking(move || {
        if data.len() > 8 << 20 {
            return Err(ApiError::payload_too_large("封面最大 8 MiB"));
        }
        let mut reader = image::ImageReader::new(Cursor::new(data))
            .with_guessed_format()
            .map_err(|_| ApiError::bad_request("无法识别封面格式"))?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(128 << 20);
        reader.limits(limits);
        let image = reader
            .decode()
            .map_err(|_| ApiError::bad_request("无法读取封面，请使用 JPEG 或 PNG 图片"))?
            .thumbnail(800, 1000)
            .to_rgb8();
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut out, image::ImageFormat::Jpeg)
            .map_err(|_| ApiError::internal("封面编码失败"))?;
        Ok(out.into_inner())
    })
    .await
    .map_err(|_| ApiError::internal("封面处理失败"))?
}
pub(crate) fn ranked_cover(path: &str) -> Option<(usize, usize, String)> {
    cover_rank(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    async fn setup() -> Arc<AppState> {
        let s = crate::router::tests::test_state().await;
        let hash = crate::auth::token_hash("library-test");
        s.db.call(move |c| {
            c.execute("INSERT INTO settings(key,value,updated_at) VALUES('admin_username','admin','2026-01-01T00:00:00Z')",[])?;
            c.execute("INSERT INTO sessions(id,token_hash,created_at,expires_at) VALUES('library-test',?1,'2026-01-01T00:00:00Z','2999-01-01T00:00:00Z')",[hash])?;
            c.execute("INSERT INTO files(id,parent_id,name,kind,status,created_at,updated_at) VALUES('game-dir',?1,'My game','directory','ready','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",[revaro_core::ids::ROOT_ID])?;
            for (id,parent,name,key,size) in [("xp3","game-dir","data.xp3","game-data",10),("other",revaro_core::ids::ROOT_ID,"private.txt","other-data",6)] {
                c.execute("INSERT INTO files(id,parent_id,name,kind,object_key,size,mime_type,status,created_at,updated_at) VALUES(?1,?2,?3,'file',?4,?5,'application/octet-stream','ready','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",params![id,parent,name,key,size])?;
            }
            Ok(())
        }).await.unwrap();
        s.store.put("game-data", b"0123456789").await.unwrap();
        s.store.put("other-data", b"secret").await.unwrap();
        s
    }
    async fn request(
        s: &Arc<AppState>,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
        auth: bool,
        range: Option<&str>,
    ) -> Response {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::ORIGIN, "http://localhost:8080");
        if auth {
            req = req.header(header::COOKIE, "revaro_session=library-test");
        }
        if let Some(range) = range {
            req = req.header(header::RANGE, range);
        }
        if body.is_some() {
            req = req.header(header::CONTENT_TYPE, "application/json");
        }
        crate::router::build(s.clone())
            .oneshot(
                req.body(body.map_or_else(Body::empty, |v| Body::from(v.to_string())))
                    .unwrap(),
            )
            .await
            .unwrap()
    }
    async fn json(r: Response) -> serde_json::Value {
        let status = r.status();
        let bytes = r.into_body().collect().await.unwrap().to_bytes();
        assert!(
            status.is_success(),
            "{status}: {}",
            String::from_utf8_lossy(&bytes)
        );
        serde_json::from_slice(&bytes).unwrap()
    }
    fn input() -> serde_json::Value {
        serde_json::json!({"file_id":"game-dir","name":"Original game","engine":"kirikiri2","entry":"data.xp3"})
    }
    #[tokio::test]
    async fn directory_catalog_crud_keeps_sources_and_private_launches() {
        let s = setup().await;
        assert_eq!(
            request(&s, "POST", "/api/library/games", Some(input()), false, None)
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let source = json(
            request(
                &s,
                "GET",
                "/api/library/games/source/game-dir",
                None,
                true,
                None,
            )
            .await,
        )
        .await;
        assert_eq!(source["entries"], serde_json::json!(["data.xp3"]));
        let game =
            json(request(&s, "POST", "/api/library/games", Some(input()), true, None).await).await;
        let id = game["id"].as_str().unwrap();
        let short_id = game["short_id"].as_str().unwrap();
        assert_eq!(game["directory"], true);
        let play = format!("/p/{short_id}/manifest");
        assert_eq!(
            request(&s, "GET", &play, None, false, None).await.status(),
            StatusCode::UNAUTHORIZED
        );
        let manifest = json(request(&s, "GET", &play, None, true, None).await).await;
        assert!(crate::modules::luneri::ids::valid_short_id(short_id));
        assert_ne!(id, short_id);
        assert_eq!(manifest["archive"], format!("/p/{short_id}/archive"));
        for suffix in ["", "/", "/manifest", "/index", "/archive"] {
            let old = format!("/play/{id}{suffix}");
            let response = request(&s, "GET", &old, None, true, None).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{old}");
            assert!(!response.headers().contains_key(header::LOCATION));
        }
        assert_eq!(
            request(&s, "GET", "/p/not-a-short-id/manifest", None, true, None)
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(manifest["directory"], true);
        assert_eq!(manifest["entries"][0]["path"], "data.xp3");
        let resource = format!("/api/library/games/{id}/resources/xp3");
        let response = request(&s, "GET", &resource, None, true, Some("bytes=2-5")).await;
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            response.into_body().collect().await.unwrap().to_bytes(),
            "2345"
        );
        assert_eq!(
            request(
                &s,
                "GET",
                &format!("/api/library/games/{id}/resources/other"),
                None,
                true,
                None
            )
            .await
            .status(),
            StatusCode::NOT_FOUND
        );
        let mut edit = input();
        edit["name"] = "Renamed game".into();
        let updated = json(
            request(
                &s,
                "PUT",
                &format!("/api/library/games/{id}"),
                Some(edit),
                true,
                None,
            )
            .await,
        )
        .await;
        assert_eq!(updated["name"], "Renamed game");
        assert_eq!(updated["short_id"], short_id);
        // Moving/renaming the source doesn't change the URL or existing saves.
        s.db.call(|c| {
            c.execute(
                "UPDATE files SET name='Moved game',parent_id=NULL WHERE id='game-dir'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
        let after = json(request(&s, "GET", &play, None, true, None).await).await;
        assert_eq!(after["save_space"], manifest["save_space"]);
        assert_eq!(after["entries"][0]["url"], resource);
        s.db.call(|c| {
            assert_eq!(
                c.query_row("SELECT count(*) FROM shares", [], |r| r.get::<_, i64>(0))?,
                0
            );
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(
            request(
                &s,
                "DELETE",
                &format!("/api/library/games/{id}"),
                None,
                true,
                None
            )
            .await
            .status(),
            StatusCode::NO_CONTENT
        );
        let list = json(request(&s, "GET", "/api/library/games", None, true, None).await).await;
        assert_eq!(list, serde_json::json!([]));
        s.db.call(|c| {
            assert_eq!(
                c.query_row("SELECT object_key FROM files WHERE id='xp3'", [], |r| {
                    r.get::<_, String>(0)
                })?,
                "game-data"
            );
            Ok(())
        })
        .await
        .unwrap();
        assert!(s.store.open_object("game-data").await.is_ok());
        assert_eq!(
            request(&s, "GET", &play, None, true, None).await.status(),
            StatusCode::NOT_FOUND
        );
    }
    #[tokio::test]
    async fn validates_source_entry_and_cover_and_preserves_catalog_when_trashed() {
        let s = setup().await;
        let mut bad = input();
        bad["entry"] = "missing.xp3".into();
        assert_eq!(
            request(&s, "POST", "/api/library/games", Some(bad), true, None)
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
        let mut bad = input();
        bad["cover"] = "data:image/png;base64,aW52YWxpZA==".into();
        assert_eq!(
            request(&s, "POST", "/api/library/games", Some(bad), true, None)
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
        let mut cover = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(4, 6)
            .write_to(&mut cover, image::ImageFormat::Png)
            .unwrap();
        let mut body = input();
        body["cover"] = format!(
            "data:image/png;base64,{}",
            STANDARD.encode(cover.into_inner())
        )
        .into();
        let game =
            json(request(&s, "POST", "/api/library/games", Some(body), true, None).await).await;
        let id = game["id"].as_str().unwrap();
        let short_id = game["short_id"].as_str().unwrap();
        assert_eq!(game["has_cover"], true);
        let cover = request(
            &s,
            "GET",
            &format!("/api/library/games/{id}/cover"),
            None,
            true,
            None,
        )
        .await;
        assert_eq!(cover.headers()[header::CONTENT_TYPE], "image/jpeg");
        s.db.call(|c| {
            c.execute(
                "UPDATE files SET deleted_at='2026-01-02T00:00:00Z' WHERE id='game-dir'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
        let games = json(request(&s, "GET", "/api/library/games", None, true, None).await).await;
        assert_eq!(games[0]["available"], false);
        assert_eq!(
            request(
                &s,
                "GET",
                &format!("/p/{short_id}/manifest"),
                None,
                true,
                None
            )
            .await
            .status(),
            StatusCode::NOT_FOUND
        );
    }
    #[tokio::test]
    async fn zip_catalog_extracts_cover_and_streams_original_archive() {
        use std::io::Write;
        let s = setup().await;
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(8, 12)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zip.start_file("Game/data.xp3", options).unwrap();
        zip.write_all(b"game-resource").unwrap();
        zip.start_file("Game/cover.png", options).unwrap();
        zip.write_all(png.get_ref()).unwrap();
        let data = zip.finish().unwrap().into_inner();
        let len = data.len() as i64;
        s.store.put("archive", &data).await.unwrap();
        s.db.call(move |c|{c.execute("INSERT INTO files(id,name,kind,object_key,size,mime_type,status,created_at,updated_at) VALUES('zip','game.zip','file','archive',?1,'application/zip','ready','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",[len])?;Ok(())}).await.unwrap();
        let mut body = input();
        body["file_id"] = "zip".into();
        let game =
            json(request(&s, "POST", "/api/library/games", Some(body), true, None).await).await;
        assert_eq!(game["has_cover"], true);
        assert_eq!(game["directory"], false);
        let short_id = game["short_id"].as_str().unwrap();
        let response = request(
            &s,
            "GET",
            &format!("/p/{short_id}/archive"),
            None,
            true,
            Some("bytes=0-3"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            &response.into_body().collect().await.unwrap().to_bytes()[..],
            &data[..4]
        );
        assert_eq!(
            request(
                &s,
                "GET",
                &format!("/p/{short_id}/archive"),
                None,
                true,
                None
            )
            .await
            .status(),
            StatusCode::BAD_REQUEST
        );
        let index =
            json(request(&s, "GET", &format!("/p/{short_id}/index"), None, true, None).await).await;
        assert_eq!(index["entries"][1]["path"], "data.xp3");
    }

    #[tokio::test]
    async fn bgi_game_catalog_and_launch() {
        let s = setup().await;
        s.db.call(move |c| {
            c.execute(
                "INSERT INTO files(id,parent_id,name,kind,status,created_at,updated_at) VALUES('bgi-dir',?1,'BGI game','directory','ready','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
                [revaro_core::ids::ROOT_ID],
            )?;
            c.execute(
                "INSERT INTO files(id,parent_id,name,kind,object_key,size,mime_type,status,created_at,updated_at) VALUES('bgi-sys','bgi-dir','system.arc','file','bgi-sys-data',10,'application/octet-stream','ready','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
        s.store.put("bgi-sys-data", b"0123456789").await.unwrap();

        let source = json(
            request(
                &s,
                "GET",
                "/api/library/games/source/bgi-dir",
                None,
                true,
                None,
            )
            .await,
        )
        .await;
        assert_eq!(source["entries"], serde_json::json!(["system.arc"]));

        let bgi_input = serde_json::json!({
            "file_id": "bgi-dir",
            "name": "Sunflower",
            "engine": "bgi",
            "entry": "system.arc"
        });
        let game = json(
            request(
                &s,
                "POST",
                "/api/library/games",
                Some(bgi_input),
                true,
                None,
            )
            .await,
        )
        .await;
        assert_eq!(game["engine"], "bgi");
        assert_eq!(game["entry"], "system.arc");
        let short_id = game["short_id"].as_str().unwrap();
        let manifest = json(
            request(
                &s,
                "GET",
                &format!("/p/{short_id}/manifest"),
                None,
                true,
                None,
            )
            .await,
        )
        .await;
        assert_eq!(manifest["engine"], "bgi");
        assert_eq!(manifest["entry"], "system.arc");
    }

    #[tokio::test]
    async fn bgi_game_with_large_runtime_resource_manifest() {
        let s = setup().await;
        let large_size: u64 = 1_617_020_594; // ~1.54 GB like data02920.arc
        let rvgame = serde_json::json!({
            "format": 1,
            "engine": "bgi",
            "source_version": "source-v1",
            "version": "v1",
            "resources": [
                {
                    "path": "system.arc",
                    "size": 3280,
                    "sha256": "3415e661c8adab716bf0def48a117ae7ccef07b60debee3df67e947493c08880",
                    "crc": 4293477557u64,
                    "object": "738e481f8ad7606752b188bba5eb325ba2eaa81363a720fd080406369d63acef",
                    "offset": 0,
                    "total": 3280
                },
                {
                    "path": "data02920.arc",
                    "size": large_size,
                    "sha256": "93f364671546ac0820cb1359947d95fbe2591a2869438d4fa4613aeebedec662",
                    "crc": 104035957,
                    "object": "93f364671546ac0820cb1359947d95fbe2591a2869438d4fa4613aeebedec662",
                    "offset": 0,
                    "total": large_size
                }
            ],
            "legacy_save_space": "revaro-space"
        });
        let bytes = serde_json::to_vec(&rvgame).unwrap();
        let hash = revaro_core::keys::sha256_hex(&bytes);
        s.store.put("bgi-rvgame-data", &bytes).await.unwrap();

        s.db.call({
            let hash = hash.clone();
            let size = bytes.len() as i64;
            move |c| {
                c.execute(
                    "INSERT INTO files(id,parent_id,name,kind,object_key,size,mime_type,status,content_hash,created_at,updated_at) VALUES('bgi-file',?1,'himanatu.rvgame','file','bgi-rvgame-data',?2,'application/vnd.revaro.game+json','ready',?3,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
                    rusqlite::params![revaro_core::ids::ROOT_ID, size, hash],
                )?;
                c.execute(
                    "INSERT INTO games(id,file_id,name,engine,entry,updated_at,short_id) VALUES('bgi-g','bgi-file','Sunflower','bgi','system.arc','2026-01-01T00:00:00Z','bgiShort1')",
                    [],
                )?;
                Ok(())
            }
        })
        .await
        .unwrap();

        let resp = request(&s, "GET", "/p/bgiShort1/manifest", None, true, None).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let manifest = json(resp).await;
        assert_eq!(manifest["engine"], "bgi");
        assert_eq!(manifest["runtime_only"], true);
        assert_eq!(manifest["entries"].as_array().unwrap().len(), 2);
    }
}
