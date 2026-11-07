//! Typed luneri API client; session, transport and errors are shared.
use super::*;

/// Read entry choices without downloading or extracting the game.
pub async fn fetch_game_entries(
    id: &str,
) -> Result<revaro_core::features::GameEntries, RequestError> {
    get_json(&format!("/api/files/{id}/game-entries")).await
}

pub async fn fetch_games() -> Result<Vec<revaro_core::luneri::Game>, RequestError> {
    get_json("/api/library/games").await
}

pub async fn fetch_recent_games() -> Result<Vec<revaro_core::luneri::Game>, RequestError> {
    get_json("/api/library/games?recent=true").await
}
pub async fn inspect_game_source(
    id: &str,
) -> Result<revaro_core::luneri::GameSource, RequestError> {
    get_json(&format!("/api/library/games/source/{id}")).await
}
pub async fn save_game(
    id: Option<&str>,
    input: &revaro_core::luneri::SaveGame,
) -> Result<revaro_core::luneri::Game, RequestError> {
    let builder = match id {
        Some(id) => Request::put(&format!("/api/library/games/{id}")),
        None => Request::post("/api/library/games"),
    };
    let request = api_request(builder)
        .json(input)
        .map_err(|e| request_transport(e.to_string()))?;
    send_json(request).await
}
pub async fn remove_game(id: &str) -> Result<(), RequestError> {
    let request = api_request(Request::delete(&format!("/api/library/games/{id}")))
        .build()
        .map_err(|e| request_transport(e.to_string()))?;
    send_empty(request).await
}

#[wasm_bindgen::prelude::wasm_bindgen(inline_js = "
export async function resetGameProgress(id) {
    await import('/galgame/cloud-saves.js');
    await window.RevaroCloudSaves.reset(id);
}
")]
extern "C" {
    #[wasm_bindgen::prelude::wasm_bindgen(catch, js_name = resetGameProgress)]
    async fn reset_game_progress_js(id: &str) -> Result<JsValue, JsValue>;
}

pub async fn reset_game_progress(id: &str) -> Result<(), RequestError> {
    reset_game_progress_js(id)
        .await
        .map(|_| ())
        .map_err(|error| RequestError {
            status: Reflect::get(&error, &"status".into())
                .ok()
                .and_then(|value| value.as_f64())
                .unwrap_or(0.0) as u16,
            code: None,
            message: Reflect::get(&error, &"message".into())
                .ok()
                .and_then(|value| value.as_string())
                .unwrap_or_else(|| "游戏进度重置失败，请重试".to_owned()),
        })
}
