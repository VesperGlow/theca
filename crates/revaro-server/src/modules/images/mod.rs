//! Gallery image operations. Shared thumbnails also serve audio/video/book covers.
use crate::{services::media, state::AppState};
use axum::{Router, routing::get};
use std::sync::Arc;
pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/files/{id}/thumbnail", get(media::thumbnail))
}

mod thumbnail;
pub(crate) use thumbnail::generate_thumbnail;
