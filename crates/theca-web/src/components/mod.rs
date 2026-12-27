//! Stateful browser views.
//!
//! The client is being migrated feature by feature. Components own only view
//! state and event wiring; HTTP payloads stay in [`crate::api`] and reusable
//! formatting stays in [`crate::logic`].

pub mod icons;

pub(crate) mod account;
pub(crate) mod content_shell;
pub(crate) mod dialogs;
pub(crate) mod directory_picker;
pub(crate) mod file_card;
pub(crate) mod login;
pub(crate) mod management;
pub(crate) mod menu;
pub(crate) mod playback;
pub(crate) mod progress_outbox;
pub(crate) mod resource_url;
pub(crate) mod selection;
pub(crate) mod selection_toolbar;
pub(crate) mod topbar;
pub(crate) mod view_memory;

pub use content_shell::ContentShell;

pub use login::LoginView;

pub(crate) mod media;
pub(crate) mod workspace;
