//! Bounded image/EPUB-cover resizing, with no cache or transport policy.
use crate::state::AppState;
use revaro_core::{classify, model::File};
use std::sync::Arc;
const MAX_THUMB_SOURCE: usize = 64 << 20;
pub(crate) async fn generate_thumbnail(state: &Arc<AppState>, file: &File) -> Option<Vec<u8>> {
    let permit = state.media.image_slots.clone().acquire_owned().await.ok()?;
    let source = if classify::is_epub_name(&file.name) {
        crate::modules::books::load_book(state.clone(), file)
            .await
            .ok()?
            .cover
            .clone()
    } else if classify::is_image(file) {
        state
            .store
            .read(&file.object_key, MAX_THUMB_SOURCE)
            .await
            .ok()?
    } else {
        return None;
    };
    if source.is_empty() {
        return None;
    }
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        revaro_media::resize_image_to_jpeg(&source, 640)
    })
    .await
    .ok()?
    .ok()
}
