//! Kirikiri2 entry contract; player assets preserve the patched WASM ABI.
use super::Engine;
pub(super) const ADAPTER: Engine = Engine {
    id: "kirikiri2",
    label: "Kirikiri2",
    player: "kirikiri2/index.html",
    entries: &[],
    extension: Some(".xp3"),
    key_config: false,
};
