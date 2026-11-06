//! Pure game-share policy shared by the file-share endpoint and Luneri.
//!
//! Token creation, expiry and persistence remain owned by the file module. The
//! policy is data-only so it can live beside the engine contract without making
//! the file module depend on the server-side Luneri routes.

use crate::{ApiError, features::ShareRequest, model::File};

pub type Settings = (Option<String>, Option<String>, Option<String>);

pub fn validate_entry_for_engine(engine: &str, entry: &str) -> Result<(), ApiError> {
    if !super::engines::find(engine).is_some_and(|adapter| adapter.accepts(entry)) {
        return Err(ApiError::bad_request(
            "entry must be a valid relative game path inside the game ZIP",
        ));
    }
    Ok(())
}

pub fn share_settings(input: &ShareRequest) -> Result<Settings, ApiError> {
    let is_game = input.share_type.as_deref() == Some("galgame");
    let (engine, entry) = if is_game {
        let engine = input
            .engine
            .as_deref()
            .filter(|engine| super::engines::find(engine).is_some())
            .ok_or_else(|| ApiError::bad_request("unsupported Galgame engine"))?;
        let entry = input
            .entry
            .clone()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| ApiError::bad_request("XP3 entry is required"))?;
        validate_entry_for_engine(engine, &entry)?;
        (Some(engine.to_owned()), Some(entry))
    } else {
        if input.engine.is_some() || input.entry.is_some() {
            return Err(ApiError::bad_request(
                "game settings require a Galgame share",
            ));
        }
        (None, None)
    };
    if input
        .key_config
        .as_ref()
        .is_some_and(|text| text.len() > 16384 || text.contains('\0'))
    {
        return Err(ApiError::bad_request(
            "Siglus key.toml 配置最多 16 KiB，且不能包含空字符",
        ));
    }
    if input
        .key_config
        .as_ref()
        .is_some_and(|text| !text.is_empty())
        && !engine
            .as_deref()
            .and_then(super::engines::find)
            .is_some_and(|adapter| {
                adapter.accepts_key_config(input.key_config.as_deref().unwrap_or_default())
            })
    {
        return Err(ApiError::bad_request("key.toml 配置仅适用于 SiglusEngine"));
    }
    Ok((engine, entry, input.key_config.clone()))
}

pub fn validate_share_source(file: &File) -> Result<(), ApiError> {
    if !file.name.to_ascii_lowercase().ends_with(".zip") {
        return Err(ApiError::bad_request(
            "Galgame shares require a complete game ZIP",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_policies_preserve_file_and_engine_boundaries() {
        assert_eq!(
            share_settings(&ShareRequest::default()).unwrap(),
            (None, None, None)
        );
        let mut request = ShareRequest {
            share_type: Some("galgame".into()),
            engine: Some("siglus".into()),
            entry: Some("Scene.chs".into()),
            key_config: Some("[game]\nkey=123".into()),
            ..Default::default()
        };
        assert!(share_settings(&request).is_ok());
        request.entry = Some("../Scene.chs".into());
        assert!(share_settings(&request).is_err());
        request.entry = Some("data.xp3".into());
        request.engine = Some("kirikiri2".into());
        assert!(share_settings(&request).is_err());
        request.key_config = None;
        assert!(share_settings(&request).is_ok());
        request.share_type = None;
        assert!(share_settings(&request).is_err());
    }

    #[test]
    fn engine_key_config_limits_cover_multibyte_and_embedded_nul() {
        let siglus = super::super::engines::find("siglus").unwrap();
        let kirikiri = super::super::engines::find("kirikiri2").unwrap();
        assert!(siglus.accepts_key_config(&"x".repeat(16384)));
        assert!(!siglus.accepts_key_config(&"字".repeat(6000)));
        assert!(!siglus.accepts_key_config("a\0b"));
        assert!(kirikiri.accepts_key_config(""));
        assert!(!kirikiri.accepts_key_config("key=1"));
    }
}
