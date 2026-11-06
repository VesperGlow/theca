//! Music metadata, subtitles/chapters and the account-wide listening queue.
mod listening;
mod metadata;
use crate::state::AppState;
use axum::Router;
pub(crate) use listening::write_listening_session;
use std::sync::Arc;
pub(crate) fn routes() -> Router<Arc<AppState>> {
    metadata::routes().merge(listening::routes())
}
