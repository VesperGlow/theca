//! Book metadata indexing and legacy reading-progress enrichment.
use crate::{
    modules::files::service::{FILE_COLUMNS, scan_file},
    state::AppState,
};
use revaro_core::{ApiError, Timestamp};
use rusqlite::OptionalExtension;
use std::sync::Arc;
pub(super) fn db(error: rusqlite::Error) -> ApiError {
    tracing::error!(%error,"book library query failed");
    ApiError::internal("database error")
}
/// Cache series metadata in the existing classification row, including negative results.
pub(crate) async fn index_book_series(state: &Arc<AppState>) -> Result<(), ApiError> {
    let files = state.db.call_api(|c| {
        let mut query = c.prepare_cached(&format!("SELECT f.* FROM (SELECT {FILE_COLUMNS} FROM files) f JOIN library_items l ON l.file_id=f.id WHERE l.kind='book' AND f.status='ready' AND f.deleted_at IS NULL AND (l.metadata_etag IS NULL OR l.metadata_etag<>COALESCE(f.etag,'')) AND NOT EXISTS(SELECT 1 FROM book_metadata_retries r WHERE r.file_id=f.id AND r.source_etag=COALESCE(f.etag,'') AND r.retry_at>?1) ORDER BY f.id LIMIT 16")).map_err(db)?;
        query.query_map([Timestamp::now().to_rfc3339()], scan_file).map_err(db)?.collect::<Result<Vec<_>,_>>().map_err(db)
    }).await?;
    let full_batch = files.len() == 16;
    for file in files {
        let _guard = state.reader.book_lock(&file.object_key).await;
        let id = file.id.clone();
        let etag = file.etag.clone();
        let current = state
            .db
            .call_api(move |c| {
                Ok(c.query_row(
                    "SELECT metadata_etag= ?2 FROM library_items WHERE file_id=?1",
                    rusqlite::params![id, etag],
                    |r| r.get::<_, Option<bool>>(0),
                )
                .optional()
                .map_err(db)?
                .flatten()
                .unwrap_or(false))
            })
            .await?;
        if current {
            continue;
        }
        let metadata = if revaro_core::classify::is_epub_name(&file.name)
            && file.size <= revaro_reader::MAX_EPUB
        {
            let permit = Arc::clone(&state.reader.work_slots)
                .acquire_owned()
                .await
                .map_err(|_| ApiError::unavailable("reader is shutting down"))?;
            match state
                .store
                .read(&file.object_key, revaro_reader::MAX_EPUB as usize)
                .await
            {
                Ok(bytes) => tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    revaro_reader::read_series(std::io::Cursor::new(bytes))
                })
                .await
                .ok()
                .and_then(Result::ok)
                .flatten(),
                Err(error) => {
                    tracing::warn!(%error, file_id=%file.id, "could not read series metadata");
                    let retry_id = file.id.clone();
                    let retry_etag = file.etag.clone();
                    let retry_at =
                        Timestamp::from_unix_millis(Timestamp::now().unix_millis() + 60_000)
                            .to_rfc3339();
                    state.db.call_api(move |c| {
                        c.execute("INSERT INTO book_metadata_retries(file_id,source_etag,retry_at) VALUES(?1,?2,?3) ON CONFLICT(file_id) DO UPDATE SET source_etag=excluded.source_etag,retry_at=excluded.retry_at", rusqlite::params![retry_id,retry_etag,retry_at]).map_err(db)?;
                        Ok(())
                    }).await?;
                    continue;
                }
            }
        } else {
            None
        };
        let (series, index) = metadata
            .map(|(name, index)| (Some(name), index))
            .unwrap_or_default();
        state.db.call_api(move |c| {
            c.execute("DELETE FROM book_metadata_retries WHERE file_id=?1", [&file.id]).map_err(db)?;
            c.execute("UPDATE library_items SET series=?2,series_index=?3,metadata_etag=?4 WHERE file_id=?1 AND kind='book' AND EXISTS(SELECT 1 FROM files WHERE id=?1 AND COALESCE(etag,'')=?4 AND name=?5 AND object_key=?6)", rusqlite::params![file.id,series,index,file.etag,file.name,file.object_key]).map_err(db)?;
            Ok(())
        }).await?;
    }
    if full_batch {
        state.maintenance.wake("book-series");
    }
    Ok(())
}

pub(crate) async fn book_reading_progress(
    state: &Arc<AppState>,
    file: &revaro_core::model::File,
    raw: Option<String>,
) -> Option<f64> {
    let raw = raw?;
    let mut progress: revaro_core::api::book::Progress = serde_json::from_str(&raw).ok()?;
    let anchor = progress.anchor.as_ref().filter(|a| a.is_valid())?;
    let percent = match progress
        .percent
        .filter(|p| p.is_finite() && (0.0..=100.0).contains(p))
    {
        Some(percent) => percent,
        None => {
            let percent =
                crate::modules::books::legacy_progress_percent(state.clone(), file, anchor).await?;
            progress.percent = Some(percent);
            let value = serde_json::to_string(&progress).ok()?;
            let key = format!("book_progress/{}", file.id);
            // Keep its timestamp and never overwrite a newer reader save.
            state
                .db
                .call_api(move |c| {
                    c.execute(
                        "UPDATE settings SET value=?1 WHERE key=?2 AND value=?3",
                        rusqlite::params![value, key, raw],
                    )
                    .map_err(db)?;
                    Ok(())
                })
                .await
                .ok()?;
            percent
        }
    };
    (percent > 0.0).then_some(percent)
}
