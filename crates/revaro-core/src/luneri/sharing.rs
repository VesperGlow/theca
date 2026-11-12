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
    if input.share_type.as_deref().is_some_and(|t| t == "galgame")
        || input.engine.is_some()
        || input.entry.is_some()
        || input.key_config.is_some()
    {
        return Err(ApiError::bad_request("Galgame sharing is not supported"));
    }
    Ok((None, None, None))
}

pub fn validate_share_source(_file: &File) -> Result<(), ApiError> {
    Err(ApiError::bad_request("Galgame sharing is not supported"))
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
        let request = ShareRequest {
            share_type: Some("galgame".into()),
            engine: Some("siglus".into()),
            entry: Some("Scene.chs".into()),
            key_config: Some("[game]\nkey=123".into()),
            ..Default::default()
        };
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
