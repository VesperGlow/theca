//! music feature views and controllers.
mod audio;
pub(crate) use audio::{AudioLyricPreview, AudioPlayer, AudioPlayerDialog};
mod audio_timeline;
pub(crate) use audio_timeline::AudioSeekInput;
mod music_player;
pub(crate) use music_player::{MusicController, PersistentMusicPlayer, PlaybackModeControl};
mod listening_sync;
pub(crate) use listening_sync::ListeningSync;
