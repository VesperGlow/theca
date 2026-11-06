//! Siglus entry contract; Japanese and Chinese scene containers remain supported.
use super::Engine;
pub(super) const ADAPTER: Engine = Engine {
    id: "siglus",
    label: "SiglusEngine",
    player: "siglus/index.html",
    entries: &["scene.pck", "scene.chs"],
    extension: None,
    key_config: true,
};
