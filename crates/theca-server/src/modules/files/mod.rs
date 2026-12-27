//! Files own the file tree, lifecycle, sharing and version history.
mod batch_download;
mod handlers;
mod listing;
pub(crate) mod service;
mod shares;
mod temporary_download;
mod uploads;
mod versions;
use crate::state::AppState;
use axum::Router;
use std::sync::Arc;
pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .merge(handlers::routes())
        .merge(uploads::routes())
        .merge(versions::routes())
        .merge(listing::routes())
        .merge(shares::routes())
        .merge(batch_download::routes())
        .merge(temporary_download::routes())
}
pub(crate) fn public_routes() -> Router<Arc<AppState>> {
    handlers::public_routes().merge(temporary_download::public_routes())
}
pub(crate) use uploads::routes as local_upload_routes;

pub(crate) use batch_download::{BatchDownloadRuntime, cleanup_archives};
pub(crate) use uploads::recover_upload_commits;
