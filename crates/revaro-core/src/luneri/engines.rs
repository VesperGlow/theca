//! Engine contracts shared by catalog validation and player selection.
//! Add an adapter here and ship its isolated player assets to register an engine.
#[derive(Debug, Clone, Copy)]
pub struct Engine {
    pub id: &'static str,
    pub label: &'static str,
    pub player: &'static str,
    pub entries: &'static [&'static str],
    pub extension: Option<&'static str>,
    pub key_config: bool,
}

pub const KIRIKIRI: Engine = Engine {
    id: "kirikiri2",
    label: "Kirikiri2",
    player: "kirikiri2/index.html",
    entries: &[],
    extension: Some(".xp3"),
    key_config: false,
};

pub const SIGLUS: Engine = Engine {
    id: "siglus",
    label: "SiglusEngine",
    player: "siglus/index.html",
    entries: &["scene.pck", "scene.chs"],
    extension: None,
    key_config: true,
};

pub const BGI: Engine = Engine {
    id: "bgi",
    label: "Ethornell (BGI)",
    player: "bgi/index.html",
    entries: &["system.arc", "sysprg.arc"],
    extension: None,
    key_config: false,
};

pub const ENGINES: &[Engine] = &[KIRIKIRI, SIGLUS, BGI];

pub fn find(id: &str) -> Option<&'static Engine> {
    ENGINES.iter().find(|engine| engine.id == id)
}

impl Engine {
    pub fn accepts_key_config(&self, text: &str) -> bool {
        text.len() <= 16384 && !text.contains('\0') && (text.is_empty() || self.key_config)
    }

    pub fn accepts(&self, entry: &str) -> bool {
        if entry.is_empty()
            || entry.len() > 512
            || entry.contains(['\\', ':', '\0', '?', '#'])
            || entry.chars().any(char::is_control)
            || entry.split('/').any(|p| matches!(p, "" | "." | ".."))
        {
            return false;
        }
        let lower = entry.to_ascii_lowercase();
        self.entries.contains(&lower.as_str())
            || self.extension.is_some_and(|suffix| lower.ends_with(suffix))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn adapters_accept_only_safe_supported_entries() {
        assert!(find("kirikiri2").unwrap().accepts("日本語/data.XP3"));
        assert!(find("siglus").unwrap().accepts("Scene.chs"));
        assert!(find("bgi").unwrap().accepts("system.arc"));
        assert!(find("bgi").unwrap().accepts("sysprg.arc"));
        for path in ["../Scene.pck", "sub/Scene.pck", "C:\\Scene.pck", "data.xp3"] {
            assert!(!find("siglus").unwrap().accepts(path));
        }
        for path in [
            "../system.arc",
            "sub/system.arc",
            "system.arc.bak",
            "data01.arc",
        ] {
            assert!(!find("bgi").unwrap().accepts(path));
        }
        assert!(find("unsupported").is_none());
    }
}
