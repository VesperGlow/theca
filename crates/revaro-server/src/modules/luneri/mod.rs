//! Luneri is Revaro's Galgame module, sharing the application's identity and data plane.
mod catalog;
mod entries;
mod ids;
mod player;
pub(crate) mod runtime;
mod saves;
use crate::state::AppState;
use axum::Router;
pub(crate) use ids::backfill as backfill_short_ids;

use std::sync::Arc;
pub(crate) fn routes() -> Router<Arc<AppState>> {
    catalog::routes()
        .merge(runtime::routes())
        .merge(saves::routes())
        .route(
            "/files/{id}/game-entries",
            axum::routing::get(entries::list),
        )
}
pub(crate) use player::routes as public_routes;

#[cfg(test)]
pub(crate) use ids::valid_short_id;
