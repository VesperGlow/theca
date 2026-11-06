//! Media-type composition. Feature modules own their viewers and players.
use leptos::ev::MouseEvent;
use leptos::prelude::*;
use revaro_core::{classify, model::File};
use wasm_bindgen::JsCast;
use web_sys::Element;

use crate::components::{
    dialogs::{DialogBackdrop, install_preview_focus, preview_key},
    icons,
    menu::{ActionMenu, MenuIcon},
    workspace::ShellContext,
};
use crate::modules::{images::ImagePreview, music::AudioPlayer, videos::VideoPlayer};

#[component]
pub(crate) fn MediaPreview(
    selected: RwSignal<Option<File>>,
    items: RwSignal<Vec<File>>,
    on_close: Callback<()>,
    on_download: Callback<File>,
    on_move: Callback<File>,
    on_copy: Callback<File>,
) -> impl IntoView {
    let shell = use_context::<ShellContext>();
    let last_id = StoredValue::new(String::new());
    Effect::new(move |_| {
        let Some(file) = selected.get() else {
            return;
        };
        if last_id.get_value() == file.id {
            return;
        }
        last_id.set_value(file.id.clone());
        if file.deleted_at.is_some() {
            return;
        }
        leptos::task::spawn_local(async move {
            let result = crate::api::update_library_item(
                &file.id,
                &revaro_core::library::ItemUpdate {
                    favorite: None,
                    opened: true,
                },
            )
            .await;
            if result.is_ok()
                && let Some(shell) = shell
                && shell.page.try_get_untracked() == Some(crate::logic::library::LibraryPage::Home)
            {
                shell.refresh.update(|r| *r += 1);
            }
        });
    });
    // Preserve the image viewer while navigating its gallery. Rebuild the
    // feature view only when the selected media type changes.
    let image = Memo::new(move |_| selected.get().as_ref().is_some_and(classify::is_image));
    view! {
        <Show when=move || image.get() fallback=move || view! {
            <PlaybackPreview selected on_close on_download on_move on_copy />
        }>
            <ImagePreview selected items on_close on_download on_move on_copy />
        </Show>
    }
}

#[component]
fn PlaybackPreview(
    selected: RwSignal<Option<File>>,
    on_close: Callback<()>,
    on_download: Callback<File>,
    on_move: Callback<File>,
    on_copy: Callback<File>,
) -> impl IntoView {
    let root = NodeRef::<leptos::html::Section>::new();
    install_preview_focus(root);
    view! {
        <DialogBackdrop class="modal-backdrop previewing".to_owned() on_close>
            <section node_ref=root class="preview-modal"
                class:audio-preview=move || selected.get().as_ref().is_some_and(classify::is_audio)
                class:video-preview=move || selected.get().as_ref().is_some_and(classify::is_video)
                role="dialog" aria-modal="true" tabindex="-1"
                aria-label=move || selected.get().map(|f| f.name).unwrap_or_default()
                on:keydown=move |event| { preview_key(root, &event, on_close); }
                on:click=move |event: MouseEvent| {
                    if event.target().and_then(|t| t.dyn_into::<Element>().ok())
                        .is_some_and(|t| t.matches(".preview-modal, .preview-stage, .chapter-audio-player, .audio-main").unwrap_or(false))
                    { event.stop_propagation(); on_close.run(()); }
                }
            >
                {move || selected.get().filter(classify::is_audio).map(|file| view! {
                    <header class="preview-commandbar">
                        <div class="preview-file-meta"><strong title=file.name.clone()>{file.name.clone()}</strong></div>
                        <div class="preview-file-actions">
                            <ActionMenu label="更多操作".to_owned() icon=MenuIcon::More>
                                <button type="button" data-close-menu="true" on:click={let f=file.clone();move |_| on_download.run(f.clone())}>{icons::download()}<span>"下载"</span></button>
                                <button type="button" data-close-menu="true" on:click={let f=file.clone();move |_| on_move.run(f.clone())}>{icons::move_icon()}<span>"移动"</span></button>
                                <button type="button" data-close-menu="true" on:click={let f=file.clone();move |_| on_copy.run(f.clone())}>{icons::copy()}<span>"复制"</span></button>
                                <p class="media-detail">{icons::info()}{crate::logic::format::format_size(u64::try_from(file.size).unwrap_or(0))}</p>
                            </ActionMenu>
                            <button class="media-icon-button preview-close" type="button" aria-label="关闭预览" title="关闭预览" on:click=move |_| on_close.run(())>{icons::x()}</button>
                        </div>
                    </header>
                })}
                <div class="preview-stage">
                    {move || selected.get().map(|file| {
                        if classify::is_audio(&file) {
                            view! { <AudioPlayer item=file /> }.into_any()
                        } else if classify::is_video(&file) {
                            view! { <VideoPlayer item=file on_close on_download on_move on_copy /> }.into_any()
                        } else { ().into_any() }
                    })}
                </div>
            </section>
        </DialogBackdrop>
    }
}
