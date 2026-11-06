//! Game share policy; file sharing owns token issuance and expiry.
use revaro_core::{ApiError, features::ShareRequest, model::File};
type Settings = (Option<String>, Option<String>, Option<String>);
pub(crate) fn share_settings(input: &ShareRequest) -> Result<Settings, ApiError> {
    let is_game = input.share_type.as_deref() == Some("galgame");
    let (engine, entry) = if is_game {
        let engine = input
            .engine
            .as_deref()
            .filter(|engine| revaro_core::luneri::engines::find(engine).is_some())
            .ok_or_else(|| ApiError::bad_request("unsupported Galgame engine"))?;
        let entry = input
            .entry
            .clone()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| ApiError::bad_request("XP3 entry is required"))?;
        super::player::validate_entry_for_engine(engine, &entry)?;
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
        && engine.as_deref() != Some("siglus")
    {
        return Err(ApiError::bad_request("key.toml 配置仅适用于 SiglusEngine"));
    }
    Ok((engine, entry, input.key_config.clone()))
}
pub(crate) fn validate_share_source(file: &File) -> Result<(), ApiError> {
    if !file.name.to_ascii_lowercase().ends_with(".zip") {
        return Err(ApiError::bad_request(
            "Galgame shares require a complete game ZIP",
        ));
    }
    Ok(())
}
