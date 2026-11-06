//! Narrow integration contract provided by the application composition root.
use crate::components::selection::SelectionMode;
use crate::logic::library::LibraryPage;
use crate::modules::music::MusicController;
use leptos::prelude::*;
use revaro_core::model::File;

#[derive(Clone, Copy)]
pub struct ShellContext {
    pub page: RwSignal<LibraryPage>,
    pub scroll_restore: RwSignal<Option<f64>>,
    pub remember_workspace: RwSignal<Option<Callback<()>>>,
    pub refresh: RwSignal<u64>,
    pub music: MusicController,
    pub open: Callback<File>,
    pub transfer: RwSignal<Option<(File, bool)>>,
    pub selection: SelectionMode,
    pub selection_overlay: Signal<bool>,
}
