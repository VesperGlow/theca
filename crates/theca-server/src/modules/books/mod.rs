//! EPUB/TXT reading, book grouping and series metadata.
mod library;
mod reader;
mod stacks;
use crate::state::AppState;
use axum::Router;
pub(crate) use library::{book_reading_progress as reading_progress, index_book_series};
pub(crate) use reader::{legacy_progress_percent, load_book};
use std::sync::Arc;
pub(crate) fn routes() -> Router<Arc<AppState>> {
    reader::routes().merge(stacks::routes())
}
