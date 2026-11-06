//! Feature composition; each child exposes only its routes and small service contract.
pub(crate) mod books;
pub(crate) mod files;
pub(crate) mod images;
pub(crate) mod luneri;
pub(crate) mod music;
pub(crate) mod videos;
use crate::state::AppState;
use axum::Router;
use std::sync::Arc;
pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .merge(files::routes())
        .merge(images::routes())
        .merge(music::routes())
        .merge(videos::routes())
        .merge(books::routes())
        .merge(luneri::routes())
}
pub(crate) fn public_routes() -> Router<Arc<AppState>> {
    files::public_routes().merge(luneri::public_routes())
}
