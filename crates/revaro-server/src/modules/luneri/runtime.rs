//! Offline, immutable runtime layout. Publication happens only after every
//! member has passed the archive decoder's CRC and our own length/hash checks.
use crate::{auth::AuthUser, state::AppState};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::get,
};
use revaro_core::{
    ApiError,
    model::{File, FileKind},
};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, io::Read, sync::Arc};

#[derive(Debug)]
pub(crate) struct Runtime {
    slots: Arc<tokio::sync::Semaphore>,
    cancel: tokio_util::sync::CancellationToken,
    tasks: std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>,
}
impl Default for Runtime {
    fn default() -> Self {
        Self {
            slots: Arc::new(tokio::sync::Semaphore::new(1)),
            cancel: tokio_util::sync::CancellationToken::new(),
            tasks: std::sync::Mutex::new(Vec::new()),
        }
    }
}
impl Runtime {
    pub(crate) async fn close(&self) {
        self.cancel.cancel();
        let tasks = std::mem::take(
            &mut *self
                .tasks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for task in tasks {
            let _ = task.await;
        }
    }
}
struct Cancellable<R> {
    inner: R,
    cancel: tokio_util::sync::CancellationToken,
}
impl<R: Read> Read for Cancellable<R> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(std::io::Error::other("game preprocessing interrupted"));
        }
        let count = b.len().min(64 << 10);
        self.inner.read(&mut b[..count])
    }
}
impl<R: std::io::Seek> std::io::Seek for Cancellable<R> {
    fn seek(&mut self, p: std::io::SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(p)
    }
}

const FORMAT: u32 = 1;
const SMALL: usize = 64 << 10;
const BLOCK: usize = 1 << 20;
const MAX_RESOURCE: usize = 4 << 30;
const MAX_TOTAL: u64 = 64 << 30;
const ROOT: &str = "galgame-runtime-v1";
pub(crate) const SOURCE_MIME: &str = "application/vnd.revaro.game+json";

pub(crate) fn is_source(file: &File) -> bool {
    file.mime_type == SOURCE_MIME
}

pub(crate) fn is_boot_asset(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    if lower == "gameexe.dat"
        || lower == "gameexe.chs"
        || lower == "scene.pck"
        || lower == "scene.chs"
        || lower == "system.arc"
        || lower == "sysprg.arc"
        || lower.ends_with(".xp3")
        || lower.ends_with("._bp")
        || lower.ends_with(".hvl")
        || lower.ends_with(".pak")
    {
        return true;
    }
    if lower.ends_with(".ini")
        || lower.ends_with(".cfg")
        || lower.ends_with(".dbs")
        || lower.ends_with(".tcr")
        || lower.ends_with(".cgm")
        || lower.ends_with(".def")
        || lower.ends_with(".tbl")
        || lower.ends_with(".json")
    {
        return true;
    }
    if lower.ends_with(".ttf")
        || lower.ends_with(".otf")
        || lower.ends_with(".fon")
        || lower.ends_with(".woff")
        || lower.ends_with(".woff2")
        || lower.contains("/font")
        || lower.starts_with("font")
    {
        return true;
    }
    if lower.ends_with("system.tjs")
        || lower.ends_with("initialize.tjs")
        || lower.ends_with("startup.tjs")
        || lower.ends_with("first.ks")
        || lower.ends_with("title.ks")
        || lower.ends_with("config.tjs")
        || lower.ends_with("init.ks")
    {
        return true;
    }
    lower.contains("_sys_")
        || lower.contains("__sys_")
        || lower.contains("_mw")
        || lower.contains("_mm")
        || lower.contains("system")
        || lower.contains("menu")
        || lower.contains("logo")
        || lower.contains("title")
        || lower.contains("button")
        || lower.contains("btn")
        || lower.contains("window")
        || lower.contains("cursor")
        || lower.contains("dialog")
        || lower.contains("caution")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Resource {
    pub path: String,
    pub size: u64,
    pub sha256: String,
    pub crc: u32,
    pub object: String,
    pub offset: u64,
    pub total: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Manifest {
    pub format: u32,
    pub engine: String,
    pub source_version: String,
    pub version: String,
    pub resources: Vec<Resource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_save_space: Option<String>,
}

/// The engine reads the selected configuration and scene container before it
/// can execute any game script. This plan never includes alternate language
/// containers or guesses scene images from neighbouring filenames.
pub(crate) fn startup_paths(manifest: &Manifest, entry: &str) -> Vec<String> {
    let candidates: &[&str] = if entry.eq_ignore_ascii_case("scene.chs") {
        &["gameexe.chs", "scene.chs"]
    } else if entry.eq_ignore_ascii_case("Scene.pck") {
        &["Gameexe.dat", "Scene.pck"]
    } else if entry.eq_ignore_ascii_case("system.arc") {
        &["system.arc", "sysprg.arc"]
    } else {
        return Vec::new();
    };
    candidates
        .iter()
        .filter_map(|candidate| {
            manifest
                .resources
                .iter()
                .find(|resource| resource.path.eq_ignore_ascii_case(candidate))
                .map(|resource| resource.path.clone())
        })
        .collect()
}

#[derive(Deserialize)]
struct StartupProfile {
    entry_sha256: String,
    config_sha256: String,
    paths: Vec<String>,
}

/// Version-bound startup references observed in the three benchmark games.
/// Unknown/changed scripts get only the mandatory boot plan above. Never
/// infer resources from neighbouring names or rewrite the game's objects.
pub(crate) fn startup_scene_paths(manifest: &Manifest, entry: &str) -> Vec<String> {
    static PROFILES: std::sync::OnceLock<Vec<StartupProfile>> = std::sync::OnceLock::new();
    let profiles = PROFILES.get_or_init(|| {
        serde_json::from_str(include_str!("siglus-startup.json")).unwrap_or_default()
    });
    let boot = startup_paths(manifest, entry);
    if boot.len() != 2 {
        return Vec::new();
    }
    let hash = |path: &str| {
        manifest
            .resources
            .iter()
            .find(|resource| resource.path.eq_ignore_ascii_case(path))
            .map(|resource| resource.sha256.as_str())
            .unwrap_or_default()
    };
    let Some(profile) = profiles
        .iter()
        .find(|p| p.entry_sha256 == hash(&boot[1]) && p.config_sha256 == hash(&boot[0]))
    else {
        return Vec::new();
    };
    let mut bytes = 0;
    profile
        .paths
        .iter()
        .filter_map(|path| {
            let resource = manifest
                .resources
                .iter()
                .find(|r| r.path.eq_ignore_ascii_case(path))?;
            if resource.size > 8 << 20 || bytes + resource.size > 8 << 20 {
                return None;
            }
            bytes += resource.size;
            Some(resource.path.clone())
        })
        .take(64)
        .collect()
}

// A promoted source is authoritative, not a disposable cache. Its file hash
// binds the manifest; it must never try to reopen the retired ZIP.
pub(crate) async fn read_source(s: &AppState, file: &File) -> Result<Manifest, ApiError> {
    let bytes = s
        .store
        .read(&file.object_key, 32 << 20)
        .await
        .map_err(failure)?;
    if revaro_core::keys::sha256_hex(&bytes) != file.content_hash {
        return Err(failure("游戏运行索引校验失败"));
    }
    let manifest: Manifest = serde_json::from_slice(&bytes).map_err(failure)?;
    if manifest.format != FORMAT
        || !matches!(manifest.engine.as_str(), "siglus" | "kirikiri2" | "bgi")
    {
        return Err(failure("不支持的游戏运行资源格式"));
    }
    validate_directory_names(
        &manifest
            .resources
            .iter()
            .map(|r| r.path.clone())
            .collect::<Vec<_>>(),
    )
    .map_err(failure)?;
    for r in &manifest.resources {
        if r.object.len() != 64
            || !r
                .object
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            || r.sha256.len() != 64
            || !r
                .sha256
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            || r.offset.checked_add(r.size).is_none_or(|end| end > r.total)
            || r.size > MAX_RESOURCE as u64
        {
            return Err(failure(format!("无效的游戏运行资源: {}", r.path)));
        }
    }
    Ok(manifest)
}
#[derive(Debug, Serialize)]
pub(crate) struct Status {
    pub status: String,
    pub completed: u64,
    pub total: u64,
    pub error: Option<String>,
}
fn failure(e: impl std::fmt::Display) -> ApiError {
    tracing::error!(error=%e, "game runtime operation failed");
    ApiError::internal("游戏预处理操作失败")
}
pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/library/games/{id}/runtime", get(status).post(requeue))
}
async fn status(
    State(s): State<Arc<AppState>>,
    _u: AuthUser,
    Path(id): Path<String>,
) -> Result<Json<Status>, ApiError> {
    super::catalog::lookup(&s, id.clone()).await?;
    s.db.call_api(move |c| {
        Ok(Json(
            c.query_row(
                "SELECT status,completed,total,error FROM game_runtimes WHERE game_id=?1",
                [id],
                |r| {
                    Ok(Status {
                        status: r.get(0)?,
                        completed: r.get::<_, i64>(1)? as u64,
                        total: r.get::<_, i64>(2)? as u64,
                        error: r.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(failure)?
            .unwrap_or(Status {
                status: "not_started".into(),
                completed: 0,
                total: 0,
                error: None,
            }),
        ))
    })
    .await
}
async fn requeue(
    State(s): State<Arc<AppState>>,
    _u: AuthUser,
    Path(id): Path<String>,
) -> Result<Json<Status>, ApiError> {
    let (game, file) = super::catalog::lookup(&s, id.clone()).await?;
    if is_source(&file) {
        return Err(ApiError::conflict("游戏已使用独立运行资源，无需重新解压"));
    }
    if !matches!(game.engine.as_str(), "siglus" | "kirikiri2" | "bgi") {
        return Err(ApiError::bad_request(
            "当前预处理版本仅支持 Siglus/KiriKiri2/BGI；其他引擎继续使用原路径",
        ));
    }
    enqueue(&s, &id).await?;
    status(State(s), _u, Path(id)).await
}
pub(crate) async fn enqueue(s: &AppState, id: &str) -> Result<(), ApiError> {
    let id = id.to_owned();
    s.db.call_api(move |c| {
        c.execute("INSERT INTO game_runtimes(game_id,status,updated_at) VALUES(?1,'queued',?2) ON CONFLICT(game_id) DO UPDATE SET status=CASE WHEN status='processing' THEN status ELSE 'queued' END,error=NULL,updated_at=excluded.updated_at", params![id,revaro_core::Timestamp::now().to_rfc3339()]).map_err(failure)?;
        Ok(())
    }).await?;
    s.maintenance.wake("game-runtime");
    Ok(())
}
pub(crate) fn file_version(file: &File) -> String {
    revaro_core::keys::sha256_hex(
        format!(
            "{}:{}:{}:{}:{}",
            file.id, file.object_key, file.etag, file.content_hash, file.size
        )
        .as_bytes(),
    )
}
async fn source_version(s: &AppState, file: &File) -> Result<String, ApiError> {
    if file.kind != FileKind::Directory {
        return Ok(file_version(file));
    }
    let mut entries = super::catalog::directory_files(s, file.id.clone()).await?;
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(revaro_core::keys::sha256_hex(
        serde_json::to_vec(
            &entries
                .iter()
                .map(|(p, f)| (p, file_version(f)))
                .collect::<Vec<_>>(),
        )
        .map_err(failure)?
        .as_slice(),
    ))
}
pub(crate) async fn manifest(
    s: &AppState,
    id: &str,
    file: &File,
) -> Result<Option<Manifest>, ApiError> {
    if is_source(file) {
        return read_source(s, file).await.map(Some);
    }
    let id = id.to_owned();
    let text =
        s.db.call_api(move |c| {
            c.query_row(
                "SELECT manifest FROM game_runtimes WHERE game_id=?1 AND status='ready'",
                [id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()
            .map(|v| v.flatten())
            .map_err(failure)
        })
        .await?;
    let Some(text) = text else { return Ok(None) };
    let parsed: Manifest = serde_json::from_str(&text).map_err(failure)?;
    if parsed.format != FORMAT || parsed.source_version != source_version(s, file).await? {
        return Ok(None);
    }
    Ok(Some(parsed))
}
/// Only metadata is read during 7z import; never extract solid blocks here.
pub(crate) async fn seven_names(s: &AppState, file: &File) -> Result<Vec<String>, ApiError> {
    let store = s.store.clone();
    let key = file.object_key.clone();
    tokio::task::spawn_blocking(move || {
        let reader = sevenz_rust2::ArchiveReader::new_with_memory_limit(
            store.open_object_blocking(&key).map_err(failure)?,
            sevenz_rust2::Password::empty(),
            128 << 10,
        )
        .map_err(failure)?;
        let names = reader
            .archive()
            .files
            .iter()
            .filter(|e| !e.is_directory)
            .map(|e| e.name.replace('\\', "/"))
            .collect::<Vec<_>>();
        normalize_names(names).map_err(failure)
    })
    .await
    .map_err(failure)?
}
fn normalize_names(mut names: Vec<String>) -> Result<Vec<String>, String> {
    if names.len() > 65536 {
        return Err("资源条目超过 65536".into());
    }
    for name in &names {
        if name.len() > 2048
            || name.contains(['\0', ':'])
            || name
                .split('/')
                .any(|p| p.is_empty() || p == "." || p == "..")
        {
            return Err(format!("非法资源路径: {name}"));
        }
    }
    let prefix = names
        .first()
        .and_then(|n| n.split_once('/'))
        .map(|(p, _)| format!("{p}/"))
        .filter(|p| names.iter().all(|n| n.starts_with(p)));
    let mut unique = HashSet::new();
    for name in &mut names {
        if let Some(prefix) = &prefix {
            *name = name[prefix.len()..].to_owned()
        }
        if name.len() > 2048
            || name.contains(['\0', ':'])
            || name
                .split('/')
                .any(|p| p.is_empty() || p == "." || p == "..")
            || !unique.insert(name.to_lowercase())
        {
            return Err(format!("非法或重复资源路径: {name}"));
        }
    }
    Ok(names)
}

fn validate_directory_names(names: &[String]) -> Result<(), String> {
    if names.len() > 65536 {
        return Err("资源条目超过 65536".into());
    }
    let mut unique = HashSet::new();
    for name in names {
        if name.len() > 2048
            || name.contains(['\0', ':'])
            || name
                .split('/')
                .any(|p| p.is_empty() || p == "." || p == "..")
            || !unique.insert(name.to_lowercase())
        {
            return Err(format!("非法或重复资源路径: {name}"));
        }
    }
    Ok(())
}
/// One maintenance task performs bounded, offline work. A process restart
/// resumes a processing row; no request handler waits for this job.
pub(crate) async fn process_next(s: &Arc<AppState>) -> Result<(), String> {
    let Ok(permit) = s.game_runtime.slots.clone().try_acquire_owned() else {
        return Ok(());
    };
    if s.game_runtime.cancel.is_cancelled() {
        return Ok(());
    }
    let id=s.db.call(|c|Ok(c.query_row("SELECT r.game_id FROM game_runtimes r JOIN games g ON g.id=r.game_id JOIN files f ON f.id=g.file_id WHERE r.status IN ('queued','processing') AND COALESCE(f.mime_type,'')<>?1 ORDER BY r.updated_at LIMIT 1",[SOURCE_MIME],|r|r.get::<_,String>(0)).optional()?)).await.map_err(|e|e.to_string())?;
    let Some(id) = id else { return Ok(()) };
    let state = s.clone();
    let task = tokio::spawn(async move {
        let _permit = permit;
        let started = std::time::Instant::now();
        if let Err(error) = build(&state, &id).await {
            tracing::error!(game_id=%id,%error,"game preprocessing failed; original path retained");
            let game_id = id.clone();
            let _ = state.db.call(move |c| {
                let tx = c.transaction()?;
                let is_source: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM games g JOIN files f ON f.id=g.file_id WHERE g.id=?1 AND f.mime_type=?2)",
                    rusqlite::params![game_id, SOURCE_MIME],
                    |r| r.get(0),
                )?;
                tx.execute("UPDATE game_runtimes SET status='failed',manifest=NULL,error=?2,updated_at=?3 WHERE game_id=?1",params![game_id,error,revaro_core::Timestamp::now().to_rfc3339()])?;
                if !is_source {
                    tx.execute("DELETE FROM game_runtime_objects WHERE game_id=?1",[game_id])?;
                }
                Ok(tx.commit()?)
            }).await;
        }
        tracing::info!(game_id=%id,ms=started.elapsed().as_millis(),"game preprocessing finished");
        state.maintenance.wake("game-runtime");
    });
    let mut tasks = s
        .game_runtime
        .tasks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    tasks.retain(|task| !task.is_finished());
    tasks.push(task);
    Ok(())
}
async fn build(s: &Arc<AppState>, id: &str) -> Result<(), String> {
    let (game, file) = super::catalog::lookup(s, id.to_owned())
        .await
        .map_err(|e| e.to_string())?;
    if !matches!(game.engine.as_str(), "siglus" | "kirikiri2" | "bgi") {
        return Err("此版本仅预处理 Siglus/KiriKiri2/BGI".into());
    }
    if is_source(&file) {
        let id_owned = id.to_owned();
        s.db.call(move |c| {
            Ok(c.execute(
                "UPDATE game_runtimes SET status='ready',completed=total,error=NULL,updated_at=?2 WHERE game_id=?1",
                params![id_owned, revaro_core::Timestamp::now().to_rfc3339()],
            )?)
        }).await.map_err(|e| e.to_string())?;
        return Ok(());
    }
    let version = source_version(s, &file).await.map_err(|e| e.to_string())?;
    let id_owned = id.to_owned();
    let version_copy = version.clone();
    s.db.call(move |c| {
        Ok(c.execute("UPDATE game_runtimes SET status='processing',source_version=?2,completed=0,total=0,error=NULL,manifest=NULL,updated_at=?3 WHERE game_id=?1",params![id_owned,version_copy,revaro_core::Timestamp::now().to_rfc3339()])?)
    }).await.map_err(|e|e.to_string())?;
    let directory = if file.kind == FileKind::Directory {
        Some(
            super::catalog::directory_files(s, file.id.clone())
                .await
                .map_err(|e| e.to_string())?,
        )
    } else {
        None
    };
    let state = s.clone();
    let id = id.to_owned();
    let engine = game.engine;
    let expected = version.clone();
    let manifest = tokio::task::spawn_blocking(move || -> Result<Manifest, String> {
        let rt = tokio::runtime::Handle::current();
        let mut writer = Builder {
            state: &state,
            rt: &rt,
            id: &id,
            resources: Vec::new(),
            boot_block: Vec::new(),
            boot_pending: Vec::new(),
            block: Vec::new(),
            pending: Vec::new(),
            bytes: 0,
            total: 0,
        };
        if let Some(mut files) = directory {
            files.sort_by(|a, b| {
                let p_a = if is_boot_asset(&a.0) { 0 } else { 1 };
                let p_b = if is_boot_asset(&b.0) { 0 } else { 1 };
                p_a.cmp(&p_b).then_with(|| a.0.cmp(&b.0))
            });
            validate_directory_names(&files.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>())?;
            writer.total = files.len();
            for (path, file) in files {
                let mut read = state
                    .store
                    .open_object_blocking(&file.object_key)
                    .map_err(|e| e.to_string())?;
                writer.add(path, file.size.max(0) as u64, &mut read)?;
            }
        } else if file.name.to_ascii_lowercase().ends_with(".7z") {
            let read = state
                .store
                .open_object_blocking(&file.object_key)
                .map_err(|e| e.to_string())?;
            let read = Cancellable {
                inner: read,
                cancel: state.game_runtime.cancel.clone(),
            };
            let mut archive = sevenz_rust2::ArchiveReader::new_with_memory_limit(
                read,
                sevenz_rust2::Password::empty(),
                128 << 10,
            )
            .map_err(|e| e.to_string())?;
            archive.set_thread_count(1);
            let names = normalize_names(
                archive
                    .archive()
                    .files
                    .iter()
                    .filter(|e| !e.is_directory)
                    .map(|e| e.name.replace('\\', "/"))
                    .collect(),
            )?;
            writer.total = names.len();
            let mut names = names.into_iter();
            archive
                .for_each_entries(|entry, reader| {
                    if !entry.is_directory {
                        writer
                            .add(
                                names.next().ok_or_else(|| {
                                    sevenz_rust2::Error::Other("7z entry order changed".into())
                                })?,
                                entry.size,
                                reader,
                            )
                            .map_err(|e| sevenz_rust2::Error::Other(e.into()))?;
                    }
                    Ok(true)
                })
                .map_err(|e| e.to_string())?;
        } else {
            let read = state
                .store
                .open_object_blocking(&file.object_key)
                .map_err(|e| e.to_string())?;
            let read = Cancellable {
                inner: read,
                cancel: state.game_runtime.cancel.clone(),
            };
            let mut archive = zip::ZipArchive::new(read).map_err(|e| e.to_string())?;
            if archive.len() > 65536 {
                return Err("ZIP 条目过多".into());
            }
            let mut indices = Vec::new();
            let mut names = Vec::new();
            for i in 0..archive.len() {
                let entry = archive.by_index(i).map_err(|e| e.to_string())?;
                if !entry.is_dir() {
                    if entry.is_symlink() {
                        return Err("不支持符号链接".into());
                    }
                    indices.push(i);
                    names.push(entry.name().map_err(|e| e.to_string())?.replace('\\', "/"));
                }
            }
            let names = normalize_names(names)?;
            writer.total = names.len();
            let mut pairs: Vec<_> = indices.into_iter().zip(names).collect();
            pairs.sort_by(|a, b| {
                let p_a = if is_boot_asset(&a.1) { 0 } else { 1 };
                let p_b = if is_boot_asset(&b.1) { 0 } else { 1 };
                p_a.cmp(&p_b).then_with(|| a.1.cmp(&b.1))
            });
            for (i, path) in pairs {
                let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
                writer.add(path, entry.size(), &mut entry)?;
            }
        }
        writer.flush()?;
        writer.resources.sort_by(|a, b| a.path.cmp(&b.path));
        let version = revaro_core::keys::sha256_hex(
            &serde_json::to_vec(&(FORMAT, &expected, &engine, &writer.resources))
                .map_err(|e| e.to_string())?,
        );
        Ok(Manifest {
            format: FORMAT,
            engine,
            source_version: expected,
            version,
            resources: writer.resources,
            legacy_save_space: None,
        })
    })
    .await
    .map_err(|e| e.to_string())??;
    // Re-read source identity immediately before atomic publication.
    let (_, live) = super::catalog::lookup(s, game.id.clone())
        .await
        .map_err(|e| e.to_string())?;
    if source_version(s, &live).await.map_err(|e| e.to_string())? != version {
        return Err("预处理期间源文件已更改，请重试".into());
    }
    let text = serde_json::to_string(&manifest).map_err(|e| e.to_string())?;
    let live_keys: HashSet<_> = manifest
        .resources
        .iter()
        .map(|r| {
            format!(
                "{ROOT}/{}/{}",
                revaro_core::keys::sha256_hex(game.id.as_bytes()),
                r.object
            )
        })
        .collect();
    s.db.call(move |c| {
        let tx = c.transaction()?;
        let keys = tx.prepare("SELECT object_key FROM game_runtime_objects WHERE game_id=?1")?.query_map([&game.id], |r| r.get::<_,String>(0))?.collect::<Result<Vec<_>,_>>()?;
        for key in keys {
            if !live_keys.contains(&key) { tx.execute("DELETE FROM game_runtime_objects WHERE game_id=?1 AND object_key=?2",params![game.id,key])?; }
        }
        tx.execute("UPDATE game_runtimes SET status='ready',manifest=?2,completed=total,error=NULL,updated_at=?3 WHERE game_id=?1",params![game.id,text,revaro_core::Timestamp::now().to_rfc3339()])?;
        Ok(tx.commit()?)
    }).await.map_err(|e|e.to_string())?;
    Ok(())
}
struct Builder<'a> {
    state: &'a AppState,
    rt: &'a tokio::runtime::Handle,
    id: &'a str,
    resources: Vec<Resource>,
    boot_block: Vec<u8>,
    boot_pending: Vec<(String, usize, usize, String, u32)>,
    block: Vec<u8>,
    pending: Vec<(String, usize, usize, String, u32)>,
    bytes: u64,
    total: usize,
}
impl Builder<'_> {
    fn publish(&self, bytes: &[u8]) -> Result<String, String> {
        let hash = revaro_core::keys::sha256_hex(bytes);
        let key = format!(
            "{ROOT}/{}/{hash}",
            revaro_core::keys::sha256_hex(self.id.as_bytes())
        );
        self.rt.block_on(async {
            // Original objects and save namespaces are never addressed here.
            if let Ok(info) = self.state.store.head(&key).await {
                if info.size != bytes.len() as i64 || self.state.store.sha256_hex(&key).await.map_err(|e|e.to_string())? != hash {
                    self.state.store.put(&key, bytes).await.map_err(|e|e.to_string())?;
                }
            } else {
                if fs2::available_space(self.state.store.root()).map_err(|e|e.to_string())? < bytes.len() as u64 + (1 << 30) {
                    return Err("游戏运行资源存储空间不足".into());
                }
                self.state.store.put_immutable(&key, bytes).await.map_err(|e|e.to_string())?;
            }
            let id=self.id.to_owned();let reference=key.clone();
            self.state.db.call(move |c|Ok(c.execute("INSERT OR IGNORE INTO game_runtime_objects(game_id,object_key) VALUES(?1,?2)",params![id,reference])?)).await.map_err(|e|e.to_string())?;
            Ok::<_,String>(())
        })?;
        Ok(key.rsplit('/').next().unwrap().to_owned())
    }
    fn add(&mut self, path: String, size: u64, reader: &mut dyn Read) -> Result<(), String> {
        if self.state.game_runtime.cancel.is_cancelled() {
            return Err("预处理已停止".into());
        }
        if size > MAX_RESOURCE as u64 || self.bytes.saturating_add(size) > MAX_TOTAL {
            return Err(format!("资源超出预处理预算: {path}"));
        }
        let mut bytes = Vec::with_capacity(size as usize);
        Cancellable {
            inner: reader,
            cancel: self.state.game_runtime.cancel.clone(),
        }
        .take(size + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{path}: {e}"))?;
        if bytes.len() as u64 != size {
            return Err(format!("资源长度错误: {path}"));
        }
        self.bytes += size;
        if !path.to_ascii_lowercase().starts_with("savedata/")
            && !path.to_ascii_lowercase().starts_with("save/")
        {
            let hash = revaro_core::keys::sha256_hex(&bytes);
            let crc = crc32fast::hash(&bytes);
            if bytes.len() <= SMALL {
                if is_boot_asset(&path) {
                    if self.boot_block.len() + bytes.len() > BLOCK {
                        self.flush_boot()?;
                    }
                    self.boot_pending
                        .push((path, self.boot_block.len(), bytes.len(), hash, crc));
                    self.boot_block.extend(bytes);
                } else {
                    if self.block.len() + bytes.len() > BLOCK {
                        self.flush_general()?;
                    }
                    self.pending
                        .push((path, self.block.len(), bytes.len(), hash, crc));
                    self.block.extend(bytes);
                }
            } else {
                let object = self.publish(&bytes)?;
                self.resources.push(Resource {
                    path,
                    size,
                    sha256: hash,
                    crc,
                    object,
                    offset: 0,
                    total: size,
                });
            }
        }
        // A tiny delay bounds disk/CPU pressure without creating extra workers.
        std::thread::sleep(std::time::Duration::from_millis(2));
        let id = self.id.to_owned();
        let completed = self.resources.len() + self.boot_pending.len() + self.pending.len();
        let total = self.total;
        self.rt
            .block_on(self.state.db.call(move |c| {
                Ok(c.execute(
                    "UPDATE game_runtimes SET completed=?2,total=?3 WHERE game_id=?1",
                    params![id, completed as i64, total as i64],
                )?)
            }))
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    fn flush_boot(&mut self) -> Result<(), String> {
        if self.boot_pending.is_empty() {
            return Ok(());
        }
        let object = self.publish(&self.boot_block)?;
        let total = self.boot_block.len() as u64;
        for (path, offset, size, sha256, crc) in self.boot_pending.drain(..) {
            self.resources.push(Resource {
                path,
                size: size as u64,
                sha256,
                crc,
                object: object.clone(),
                offset: offset as u64,
                total,
            });
        }
        self.boot_block.clear();
        Ok(())
    }
    fn flush_general(&mut self) -> Result<(), String> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let object = self.publish(&self.block)?;
        let total = self.block.len() as u64;
        for (path, offset, size, sha256, crc) in self.pending.drain(..) {
            self.resources.push(Resource {
                path,
                size: size as u64,
                sha256,
                crc,
                object: object.clone(),
                offset: offset as u64,
                total,
            });
        }
        self.block.clear();
        Ok(())
    }
    fn flush(&mut self) -> Result<(), String> {
        self.flush_boot()?;
        self.flush_general()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn startup_manifest() -> Manifest {
        Manifest {
            format: FORMAT,
            engine: "siglus".into(),
            source_version: "source".into(),
            version: "version".into(),
            resources: Vec::new(),
            legacy_save_space: None,
        }
    }
    fn boot_resource(path: &str, hash: &str) -> Resource {
        Resource {
            path: path.into(),
            size: 3,
            sha256: hash.into(),
            crc: 0,
            object: "object".into(),
            offset: 0,
            total: 3,
        }
    }
    #[test]
    fn startup_uses_only_selected_existing_boot_files() {
        let mut manifest = startup_manifest();
        for path in ["gameexe.chs", "SCENE.CHS", "Gameexe.dat", "Scene.pck"] {
            manifest.resources.push(boot_resource(path, "hash"));
        }
        assert_eq!(
            startup_paths(&manifest, "scene.chs"),
            ["gameexe.chs", "SCENE.CHS"]
        );
        assert_eq!(
            startup_paths(&manifest, "Scene.pck"),
            ["Gameexe.dat", "Scene.pck"]
        );
        manifest.resources.retain(|r| r.path != "gameexe.chs");
        assert_eq!(startup_paths(&manifest, "scene.chs"), ["SCENE.CHS"]);
        assert!(startup_paths(&manifest, "unknown.pck").is_empty());
    }
    #[test]
    fn startup_profile_requires_both_script_hashes_and_bounded_existing_resources() {
        let profiles: Vec<StartupProfile> =
            serde_json::from_str(include_str!("siglus-startup.json")).unwrap();
        let profile = &profiles[0];
        let mut manifest = startup_manifest();
        manifest.resources = vec![
            boot_resource("scene.chs", &profile.entry_sha256),
            boot_resource("gameexe.chs", &profile.config_sha256),
            boot_resource(&profile.paths[0], "image"),
            boot_resource(&profile.paths[1], "image"),
        ];
        manifest.resources[3].size = 9 << 20;
        assert_eq!(
            startup_scene_paths(&manifest, "scene.chs"),
            [profile.paths[0].clone()]
        );
        manifest.resources[0].sha256 = "changed".into();
        assert!(startup_scene_paths(&manifest, "scene.chs").is_empty());
        manifest.resources[0].sha256 = profile.entry_sha256.clone();
        manifest.resources[1].sha256 = "changed".into();
        assert!(startup_scene_paths(&manifest, "scene.chs").is_empty());
    }
    #[test]
    fn paths_are_unambiguous_and_confined() {
        assert_eq!(
            normalize_names(vec!["game/a".into(), "game/b".into()]).unwrap(),
            vec!["a", "b"]
        );
        for names in [
            vec!["../x".into()],
            vec!["x/../../escape".into(), "a".into()],
            vec!["a".into(), "A".into()],
            vec!["C:/x".into()],
        ] {
            assert!(normalize_names(names).is_err());
        }
    }
    #[test]
    fn boot_assets_recognize_configs_fonts_scripts_and_ui() {
        assert!(is_boot_asset("Gameexe.dat"));
        assert!(is_boot_asset("data.xp3"));
        assert!(is_boot_asset("dat/mode.cgm"));
        assert!(is_boot_asset("fonts/simsun.ttf"));
        assert!(is_boot_asset("g00/__sys_mw01c01.g00"));
        assert!(is_boot_asset("system/initialize.tjs"));
        assert!(is_boot_asset("first.ks"));
        assert!(!is_boot_asset("bgimage/bg001.png"));
        assert!(!is_boot_asset("voice/v0001.ogg"));
    }
}
