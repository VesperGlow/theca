//! Typed files API client; session, transport and errors are shared.
use super::*;

/// Fetch a directory's metadata and breadcrumb trail.
pub async fn fetch_file(id: &str) -> Result<FileDetail, RequestError> {
    get_json(&format!("/api/files/{id}")).await
}

/// Fetch the live children and aggregate counters of a directory.
/// Fetch only the directory entries for callers whose historical contract did
/// not consume aggregate byte/file counters.
pub async fn fetch_child_items(id: &str) -> Result<Vec<revaro_core::model::File>, RequestError> {
    let response: ChildItems = get_json(&format!("/api/files/{id}/children")).await?;
    Ok(response.items)
}

/// Fetch the UTF-8 content and optimistic-concurrency ETag of an editable file.
pub async fn fetch_document(id: &str) -> Result<DocumentContent, RequestError> {
    get_json(&format!("/api/files/{id}/content")).await
}

/// Create a new editable document in a directory.
pub async fn create_document(
    request: &CreateDocumentRequest,
) -> Result<revaro_core::model::File, RequestError> {
    let request = api_request(Request::post("/api/documents"))
        .json(request)
        .map_err(|error| request_transport(error.to_string()))?;
    send_json(request).await
}

/// Save an editable document with its last observed ETag.
pub async fn update_document(
    id: &str,
    request: &UpdateDocumentRequest,
) -> Result<revaro_core::model::File, RequestError> {
    let request = api_request(Request::put(&format!("/api/files/{id}/content")))
        .json(request)
        .map_err(|error| request_transport(error.to_string()))?;
    send_json(request).await
}

/// Fetch the top-level entries in the trash.
pub async fn fetch_trash() -> Result<Trash, RequestError> {
    get_json("/api/trash").await
}

/// Start or resume a browser upload session.
pub async fn create_upload(request: &CreateUploadRequest) -> Result<CreateUpload, RequestError> {
    let request = api_request(Request::post("/api/uploads"))
        .json(request)
        .map_err(|error| request_transport(error.to_string()))?;
    send_json(request).await
}

/// Read the server-side state of an upload session for local resume.
pub async fn fetch_upload(id: &str) -> Result<UploadStatus, RequestError> {
    get_json(&format!("/api/uploads/{id}")).await
}

/// Commit the upload transaction. The historical client disabled its generic
/// 60-second timeout for this verification call and relied on the caller's
/// abort signal instead, so a large local-disk hash is not cut off early. It
/// also ignored the successful response body, so only the HTTP result is
/// consumed here.
pub async fn complete_upload(
    id: &str,
    request: &CompleteUploadRequest,
    signal: Option<&web_sys::AbortSignal>,
) -> Result<(), RequestError> {
    let request = api_request_with_timeout(
        Request::post(&format!("/api/uploads/{id}/complete")),
        0,
        signal,
    )
    .json(request)
    .map_err(|error| request_transport(error.to_string()))?;
    send_empty(request).await
}

/// Abandon a session and remove its pending file row and staging bytes.
pub async fn abort_upload(id: &str) -> Result<(), RequestError> {
    let request = api_request(Request::delete(&format!("/api/uploads/{id}")))
        .build()
        .map_err(|error| request_transport(error.to_string()))?;
    send_empty(request).await
}

/// Create a directory below a live directory.
pub async fn create_directory(
    request: &CreateDirectoryRequest,
) -> Result<revaro_core::model::File, RequestError> {
    let request = api_request(Request::post("/api/directories"))
        .json(request)
        .map_err(|error| request_transport(error.to_string()))?;
    send_json(request).await
}

/// Create a directory from the foreground file-browser action.
///
/// The historical action ignored the successful response body. Upload
/// directory creation still uses [`create_directory`] because it needs the
/// returned folder record to build its local path tree.
pub async fn create_directory_action(request: &CreateDirectoryRequest) -> Result<(), RequestError> {
    let request = api_request(Request::post("/api/directories"))
        .json(request)
        .map_err(|error| request_transport(error.to_string()))?;
    send_empty(request).await
}

/// Apply a file-browser rename or move.
///
/// The historical foreground action only consumed the success status, so the
/// response body is intentionally ignored here.
pub async fn patch_file(id: &str, request: &PatchFileRequest) -> Result<(), RequestError> {
    let request = api_request(Request::patch(&format!("/api/files/{id}")))
        .json(request)
        .map_err(|error| request_transport(error.to_string()))?;
    send_empty(request).await
}

/// Copy a file-browser item while consuming only the success status.
pub async fn copy_file(id: &str, request: &CopyFileRequest) -> Result<(), RequestError> {
    let request = api_request(Request::post(&format!("/api/files/{id}/copy")))
        .json(request)
        .map_err(|error| request_transport(error.to_string()))?;
    send_empty(request).await
}

/// Move a live item into the trash.
pub async fn delete_file(id: &str) -> Result<(), RequestError> {
    let request = api_request(Request::delete(&format!("/api/files/{id}")))
        .build()
        .map_err(|error| request_transport(error.to_string()))?;
    send_empty(request).await
}

/// Restore one root item from the trash.
pub async fn restore_trash(id: &str) -> Result<(), RequestError> {
    let request = api_request(Request::post(&format!("/api/trash/{id}/restore")))
        .build()
        .map_err(|error| request_transport(error.to_string()))?;
    send_empty(request).await
}

/// Permanently remove one root item from the trash.
pub async fn purge_trash(id: &str) -> Result<(), RequestError> {
    let request = api_request(Request::delete(&format!("/api/trash/{id}")))
        .build()
        .map_err(|error| request_transport(error.to_string()))?;
    send_empty(request).await
}

/// Permanently remove every item currently in the trash.
pub async fn empty_trash() -> Result<(), RequestError> {
    let request = api_request(Request::delete("/api/trash"))
        .build()
        .map_err(|error| request_transport(error.to_string()))?;
    send_empty(request).await
}

/// Read the current public-share state of a file.
pub async fn fetch_share(id: &str) -> Result<ShareStatus, RequestError> {
    get_json(&format!("/api/files/{id}/share")).await
}

/// Create or replace a public-share link.
pub async fn create_share(
    id: &str,
    expiry: Option<i64>,
    custom_slug: String,
    share_type: String,
    engine: String,
    entry: String,
    key_config: String,
) -> Result<ShareStatus, RequestError> {
    let request = api_request(Request::post(&format!("/api/files/{id}/share")))
        .json(&revaro_core::features::ShareRequest {
            expires_in_seconds: expiry,
            custom_slug: (!custom_slug.is_empty()).then_some(custom_slug),
            engine: (share_type == "galgame").then_some(engine.clone()),
            entry: (share_type == "galgame").then_some(entry),
            key_config: (share_type == "galgame" && engine == "siglus").then_some(key_config),
            share_type: (share_type == "galgame").then_some(share_type),
        })
        .map_err(|e| request_transport(e.to_string()))?;
    send_json(request).await
}

/// Read the current temporary direct-download link state.
pub async fn fetch_temporary_link(id: &str) -> Result<TemporaryDownloadLink, RequestError> {
    get_json(&format!("/api/files/{id}/temporary-link")).await
}

/// Create or replace a temporary direct-download link.
pub async fn create_temporary_link(
    id: &str,
    expiry: Option<i64>,
) -> Result<TemporaryDownloadLink, RequestError> {
    let request = api_request(Request::post(&format!("/api/files/{id}/temporary-link")))
        .json(&TemporaryDownloadLinkRequest {
            expires_in_seconds: expiry,
        })
        .map_err(|error| request_transport(error.to_string()))?;
    send_json(request).await
}

/// Revoke a temporary direct-download link.
pub async fn revoke_temporary_link(id: &str) -> Result<(), RequestError> {
    let request = api_request(Request::delete(&format!("/api/files/{id}/temporary-link")))
        .build()
        .map_err(|error| request_transport(error.to_string()))?;
    send_empty(request).await
}

pub async fn fetch_listing(
    parent: &str,
    q: &str,
    sort: &str,
    offset: i64,
) -> Result<revaro_core::features::Listing, RequestError> {
    fetch_listing_limit(parent, q, sort, offset, 100).await
}

pub async fn fetch_listing_limit(
    parent: &str,
    q: &str,
    sort: &str,
    offset: i64,
    limit: i64,
) -> Result<revaro_core::features::Listing, RequestError> {
    let descending = sort.ends_with("_desc");
    let sort = sort.strip_suffix("_desc").unwrap_or(sort);
    let encoded: String = js_sys::encode_uri_component(q).into();
    get_json(&format!(
        "/api/files?q={encoded}&sort={sort}&descending={descending}&offset={offset}&limit={limit}&parent_id={parent}"
    ))
    .await
}

pub async fn fetch_shares(offset: i64) -> Result<SharePage, RequestError> {
    let items: Vec<revaro_core::features::ShareEntry> =
        get_json(&format!("/api/shares?offset={offset}")).await?;
    // The endpoint has no total count. Check the following batch only when the
    // current one is full, so an exact full page does not offer an empty page.
    let has_next = if items.len() == SHARE_PAGE_SIZE as usize {
        let next: Vec<revaro_core::features::ShareEntry> =
            get_json(&format!("/api/shares?offset={}", offset + SHARE_PAGE_SIZE)).await?;
        !next.is_empty()
    } else {
        false
    };
    Ok(SharePage { items, has_next })
}

pub async fn fetch_versions(
    id: &str,
) -> Result<Vec<revaro_core::features::DocumentVersion>, RequestError> {
    get_json(&format!("/api/files/{id}/versions")).await
}

pub async fn fetch_version_content(id: &str, version: &str) -> Result<String, RequestError> {
    get_json(&format!("/api/files/{id}/versions/{version}/content")).await
}

pub async fn restore_version(
    id: &str,
    version: &str,
    etag: &str,
) -> Result<revaro_core::model::File, RequestError> {
    let request = api_request(Request::post(&format!(
        "/api/files/{id}/versions/{version}/restore"
    )))
    .json(&revaro_core::features::RestoreVersionRequest {
        etag: etag.to_owned(),
    })
    .map_err(|e| request_transport(e.to_string()))?;
    send_json(request).await
}

/// Revoke a public-share link.
pub async fn revoke_share(id: &str) -> Result<(), RequestError> {
    let request = api_request(Request::delete(&format!("/api/files/{id}/share")))
        .build()
        .map_err(|error| request_transport(error.to_string()))?;
    send_empty(request).await
}

/// Reserve a resumable, user-bound ZIP download ticket for multiple files.
pub async fn prepare_batch_download(ids: Vec<String>) -> Result<BatchDownloadTicket, RequestError> {
    let request = api_request(Request::post("/api/files/batch-download/prepare"))
        .json(&BatchDownloadRequest { ids })
        .map_err(|error| request_transport(error.to_string()))?;
    // The reference client validates the token after decoding the response:
    // a successful `{}`/`{"token":null}` response becomes the explicit
    // "batch download preparation failed" feedback instead of a JSON parser
    // error. Keep the wire type strict for callers while preserving that
    // observable branch.
    #[derive(serde::Deserialize)]
    struct Response {
        token: Option<String>,
    }
    let response: Response = send_json(request).await?;
    let Some(token) = response.token.filter(|token| !token.is_empty()) else {
        return Err(RequestError {
            status: 0,
            code: None,
            message: "批量下载准备失败".to_owned(),
        });
    };
    Ok(BatchDownloadTicket { token })
}
