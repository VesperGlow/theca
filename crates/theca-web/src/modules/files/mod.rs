//! files feature views and controllers.
mod file_browser;
pub(crate) use file_browser::{FileBrowser, download_file};
mod file_browser_header;
pub(crate) use file_browser_header::FileBrowserHeader;
mod editor;
pub(crate) use editor::{DocumentEditor, EditorMode, after_layout};
mod drafts;
pub(crate) use drafts::{clear_all as clear_drafts, flush_all as flush_drafts};
mod share;
pub(crate) use share::ShareDialog;
mod temporary_link;
pub(crate) use temporary_link::TemporaryLinkDialog;
mod transfer;
pub(crate) use transfer::{TransferDialog, TransferMode};
mod uploads;
pub(crate) use uploads::{
    UiUploadController, UploadController, UploadProgress, UploadRefresh, UploadSurface,
};
mod version_history;
pub(crate) use version_history::{HistoryPreview, VersionHistory};
