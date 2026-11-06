//! Typed books API client; session, transport and errors are shared.
use super::*;

/// Fetch the parsed title and table of contents for a book.
pub async fn fetch_book(id: &str) -> Result<BookInfo, RequestError> {
    get_json(&format!("/api/files/{id}/book")).await
}

/// Fetch the durable reading anchor, if one exists.
pub async fn fetch_book_progress(id: &str) -> Result<BookProgress, RequestError> {
    get_json(&format!("/api/files/{id}/book/progress")).await
}

/// Save a durable reading anchor.
pub async fn save_book_progress(
    id: &str,
    progress: &SaveProgressRequest,
) -> Result<(), RequestError> {
    let request = api_request(Request::put(&format!("/api/files/{id}/book/progress")))
        .json(progress)
        .map_err(|error| request_transport(error.to_string()))?;
    send_empty(request).await
}

/// Fetch the no-cache flow manifest used to lay out the book.
pub async fn fetch_book_flow(id: &str) -> Result<FlowManifest, RequestError> {
    get_json_with_timeout(
        &format!("/api/files/{id}/book/flow"),
        READER_FLOW_TIMEOUT_MS,
    )
    .await
}

/// Fetch one sanitized flow chunk as HTML.
pub async fn fetch_book_chunk(id: &str, index: i32) -> Result<String, RequestError> {
    // The shared transport intercepts this request, including body stalls.
    let response = Request::get(&format!("/api/files/{id}/book/flow/chunks/{index}"))
        .credentials(RequestCredentials::SameOrigin)
        .send()
        .await
        .map_err(|error| request_transport(error.to_string()))?;
    if response.ok() {
        return response
            .text()
            .await
            .map_err(|error| request_transport(error.to_string()));
    }
    Err(decode_request_error(response).await)
}

pub fn save_book_progress_keepalive(id: &str, progress: &SaveProgressRequest) {
    save_json_keepalive(&format!("/api/files/{id}/book/progress"), progress);
}

pub async fn fetch_stacks() -> Result<Vec<revaro_core::stacks::Stack>, RequestError> {
    get_json("/api/library/stacks").await
}

pub async fn fetch_stack_suggestions()
-> Result<(Vec<revaro_core::stacks::StackSuggestion>, bool), RequestError> {
    let response = api_request(Request::get("/api/library/stack-suggestions"))
        .send()
        .await
        .map_err(|error| request_transport(error.to_string()))?;
    if !response.ok() {
        return Err(decode_request_error(response).await);
    }
    let pending = response.headers().get("x-revaro-index-pending").as_deref() == Some("1");
    let list = response
        .json()
        .await
        .map_err(|error| request_transport(error.to_string()))?;
    Ok((list, pending))
}

pub async fn create_stack(
    name: &str,
    file_ids: Vec<String>,
) -> Result<revaro_core::stacks::Stack, RequestError> {
    let request = api_request(Request::post("/api/library/stacks"))
        .json(&revaro_core::stacks::CreateStack {
            name: name.to_owned(),
            file_ids,
        })
        .map_err(|e| request_transport(e.to_string()))?;
    send_json(request).await
}

pub async fn rename_stack(id: &str, name: &str) -> Result<(), RequestError> {
    let request = api_request(Request::patch(&format!("/api/library/stacks/{id}")))
        .json(&revaro_core::stacks::RenameStack {
            name: name.to_owned(),
        })
        .map_err(|e| request_transport(e.to_string()))?;
    send_empty(request).await
}

pub async fn stack_members(id: &str, file_ids: Vec<String>, add: bool) -> Result<(), RequestError> {
    let path = format!("/api/library/stacks/{id}/items");
    let request = api_request(if add {
        Request::post(&path)
    } else {
        Request::delete(&path)
    })
    .json(&revaro_core::stacks::StackMembers { file_ids })
    .map_err(|e| request_transport(e.to_string()))?;
    send_empty(request).await
}

pub async fn reorder_stack(id: &str, file_ids: Vec<String>) -> Result<(), RequestError> {
    let request = api_request(Request::put(&format!("/api/library/stacks/{id}/order")))
        .json(&revaro_core::stacks::StackMembers { file_ids })
        .map_err(|e| request_transport(e.to_string()))?;
    send_empty(request).await
}

pub async fn dissolve_stack(id: &str) -> Result<(), RequestError> {
    send_empty(
        api_request(Request::delete(&format!("/api/library/stacks/{id}")))
            .build()
            .map_err(|e| request_transport(e.to_string()))?,
    )
    .await
}
