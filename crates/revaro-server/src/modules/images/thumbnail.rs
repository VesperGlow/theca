//! Bounded image resizing, with no source-format, cache or transport policy.
use crate::state::AppState;
use revaro_core::{classify, model::File};
use std::sync::Arc;
const MAX_THUMB_SOURCE: usize = 64 << 20;
pub(crate) async fn generate_thumbnail(state: &Arc<AppState>, file: &File) -> Option<Vec<u8>> {
    let permit = state.media.image_slots.clone().acquire_owned().await.ok()?;
    if !classify::is_image(file) {
        return None;
    }
    let source = state
        .store
        .read(&file.object_key, MAX_THUMB_SOURCE)
        .await
        .ok()?;
    resize_with_permit(source, permit).await
}
/// Shared callers can resize an already-decoded cover without giving images
/// knowledge of book formats or their reader service.
pub(crate) async fn resize_thumbnail(state: &Arc<AppState>, source: Vec<u8>) -> Option<Vec<u8>> {
    let permit = state.media.image_slots.clone().acquire_owned().await.ok()?;
    resize_with_permit(source, permit).await
}
async fn resize_with_permit(
    source: Vec<u8>,
    permit: tokio::sync::OwnedSemaphorePermit,
) -> Option<Vec<u8>> {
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
