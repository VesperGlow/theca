//! Typed API operations. The shared document/worker transport owns request
//! progress deadlines, safe retries and recovery for every file consumer.
//! Mutations without an idempotency contract are never blindly replayed.

use gloo_net::http::{Request, RequestBuilder};
use js_sys::{Object, Reflect};
use revaro_core::api::auth::{
    AvatarRequest, ChangePasswordRequest, ChangeUsernameRequest, LoginRequest, PasswordCodeRequest,
    PasswordRequest, Session, TotpRecovery, TotpSetup, TotpStatus,
};
use revaro_core::api::book::{Info as BookInfo, Progress as BookProgress, SaveProgressRequest};
use revaro_core::api::files::{
    ChildItems, CopyFileRequest, CreateDirectoryRequest, CreateDocumentRequest, DocumentContent,
    FileDetail, PatchFileRequest, TemporaryDownloadLink, TemporaryDownloadLinkRequest, Trash,
    UpdateDocumentRequest,
};
use revaro_core::api::media::AudioMedia;
use revaro_core::api::share::Status as ShareStatus;
use revaro_core::api::uploads::{
    CompleteUploadRequest, CreateUpload, CreateUploadRequest, UploadStatus,
};
use revaro_core::api::{BatchDownloadRequest, BatchDownloadTicket};
use revaro_core::model::MediaProgress;
use revaro_core::reader::FlowManifest;
use revaro_core::{ErrorCode, ErrorEnvelope};
use wasm_bindgen::JsValue;
use web_sys::{AbortSignal, Request as BrowserRequest, RequestCredentials, RequestInit};

// The shared transport owns stall deadlines and retries; a second timer
// would prematurely abort a healthy reconnecting transfer.
const API_TIMEOUT_MS: u32 = 0;
const READER_FLOW_TIMEOUT_MS: u32 = 0;

/// A failed request to an authenticated JSON endpoint.
///
/// Keeping the status and optional shared error code alongside the message
/// lets the view distinguish an expired session from a server-side failure
/// without matching translated text. The browser only receives the server's
/// envelope; transport and malformed-response failures are represented with
/// status `0`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestError {
    /// HTTP status, or `0` when no usable HTTP response arrived.
    pub status: u16,
    /// Machine-readable code from the shared error envelope, when present.
    pub code: Option<ErrorCode>,
    /// Human-readable failure detail.
    pub message: String,
}

impl RequestError {
    /// True when the browser should return to the login screen.
    #[must_use]
    pub fn is_unauthorized(&self) -> bool {
        self.status == 401
    }
    /// True when the server is asking for a TOTP or recovery code.
    ///
    /// `useAuthSession.submitLogin` treated this code as "show the second field
    /// and keep going", not as a final failure, so the distinction has to
    /// survive deserialization.
    #[must_use]
    pub fn requires_second_factor(&self) -> bool {
        self.code.as_ref() == Some(&ErrorCode::TOTP_REQUIRED)
    }

    /// True when a supplied second factor was rejected.
    #[must_use]
    pub fn second_factor_rejected(&self) -> bool {
        self.code.as_ref() == Some(&ErrorCode::INVALID_SECOND_FACTOR)
    }
}

/// Fetch the current session, or `None` when the visitor is not signed in.
///
/// Only 401 means signed out. A temporary network/server error must preserve
/// the cookie and offer a retry instead of showing an unrelated login form.
pub async fn fetch_session() -> Result<Option<Session>, RequestError> {
    let response = api_request(Request::get("/api/auth/me"))
        .send()
        .await
        .map_err(|error| request_transport(error.to_string()))?;
    if response.status() == 401 {
        return Ok(None);
    }
    if !response.ok() {
        return Err(decode_request_error(response).await);
    }
    response
        .json::<Session>()
        .await
        .map(Some)
        .map_err(|error| request_transport(error.to_string()))
}

/// Fetch a saved playback position. The server returns zeroes for a first play.
pub async fn fetch_media_progress(id: &str) -> Result<MediaProgress, RequestError> {
    get_json(&format!("/api/files/{id}/media/progress")).await
}

/// Save the final playback position while a media preview is being removed.
///
/// The reference Vue player deliberately used a fire-and-forget same-origin
/// `fetch` with `keepalive: true` during unmount so the browser can finish the
/// small request while the preview and its ordinary request timers disappear.
/// `web-sys` does not expose that dictionary member in the pinned version, so
/// set it through the DOM dictionary object before constructing the request.
pub async fn save_media_progress_keepalive(
    id: &str,
    progress: &revaro_core::progress::SaveMediaProgress,
) -> Result<MediaProgress, RequestError> {
    put_progress_keepalive(&format!("/api/files/{id}/media/progress"), progress).await
}

async fn put_progress_keepalive<T: serde::de::DeserializeOwned>(
    path: &str,
    progress: &impl serde::Serialize,
) -> Result<T, RequestError> {
    let window = web_sys::window().ok_or_else(|| request_transport("window unavailable".into()))?;
    let body = serde_json::to_string(progress).map_err(|e| request_transport(e.to_string()))?;
    let init = RequestInit::new();
    init.set_method("PUT");
    init.set_credentials(RequestCredentials::SameOrigin);
    init.set_body(&JsValue::from_str(&body));
    let _ = Reflect::set(
        init.as_ref(),
        &JsValue::from_str("keepalive"),
        &JsValue::TRUE,
    );
    let request = BrowserRequest::new_with_str_and_init(path, &init)
        .map_err(|e| request_transport(format!("{e:?}")))?;
    request
        .headers()
        .set("Content-Type", "application/json")
        .map_err(|e| request_transport(format!("{e:?}")))?;
    use wasm_bindgen::JsCast as _;
    let response: web_sys::Response =
        wasm_bindgen_futures::JsFuture::from(window.fetch_with_request(&request))
            .await
            .map_err(|e| request_transport(format!("{e:?}")))?
            .unchecked_into();
    if !response.ok() {
        return Err(RequestError {
            status: response.status(),
            code: None,
            message: "播放进度同步失败".into(),
        });
    }
    let text = wasm_bindgen_futures::JsFuture::from(
        response
            .text()
            .map_err(|e| request_transport(format!("{e:?}")))?,
    )
    .await
    .map_err(|e| request_transport(format!("{e:?}")))?;
    serde_json::from_str(&text.as_string().unwrap_or_default())
        .map_err(|e| request_transport(e.to_string()))
}

fn save_json_keepalive(path: &str, value: &impl serde::Serialize) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let Ok(body) = serde_json::to_string(value) else {
        return;
    };

    let init = RequestInit::new();
    init.set_method("PUT");
    init.set_credentials(RequestCredentials::SameOrigin);
    init.set_body(&JsValue::from_str(&body));
    let _ = Reflect::set(
        init.as_ref(),
        &JsValue::from_str("keepalive"),
        &JsValue::TRUE,
    );

    let headers = Object::new();
    let _ = Reflect::set(
        headers.as_ref(),
        &JsValue::from_str("Content-Type"),
        &JsValue::from_str("application/json"),
    );
    init.set_headers(headers.as_ref());

    let Ok(request) = BrowserRequest::new_with_str_and_init(path, &init) else {
        return;
    };
    let _ = window.fetch_with_request(&request);
}

/// Compact storage and runtime metrics for the topbar status popover.
pub use revaro_core::system::SystemStatusSummary;

pub async fn fetch_system_status() -> Result<SystemStatusSummary, RequestError> {
    get_json("/api/system/status").await
}

#[derive(Clone, Default)]
pub struct LibraryQuery {
    pub kind: String,
    pub query: String,
    pub sort: String,
    pub favorite: bool,
    pub collection: String,
    pub recent: bool,
    pub opened_only: bool,
    pub group_stacks: bool,
    pub stack: String,
    pub offset: i64,
    pub limit: Option<i64>,
}

pub async fn fetch_library(
    query: &LibraryQuery,
) -> Result<revaro_core::library::LibraryListing, RequestError> {
    fetch_library_with_signal(query, None).await
}

pub async fn fetch_library_with_signal(
    query: &LibraryQuery,
    signal: Option<&AbortSignal>,
) -> Result<revaro_core::library::LibraryListing, RequestError> {
    let mut path = format!(
        "/api/library/items?limit={}&offset={}&favorite={}&recent={}&opened_only={}&group_stacks={}&q={}&sort={}",
        query.limit.unwrap_or(60),
        query.offset,
        query.favorite,
        query.recent,
        query.opened_only,
        query.group_stacks,
        js_sys::encode_uri_component(&query.query),
        js_sys::encode_uri_component(&query.sort)
    );
    if !query.kind.is_empty() {
        path.push_str(&format!(
            "&kind={}",
            js_sys::encode_uri_component(&query.kind)
        ));
    }
    if !query.stack.is_empty() {
        path.push_str(&format!(
            "&stack={}",
            js_sys::encode_uri_component(&query.stack)
        ));
    }
    if !query.collection.is_empty() {
        path.push_str(&format!(
            "&collection={}",
            js_sys::encode_uri_component(&query.collection)
        ));
    }
    let request = api_request_with_timeout(Request::get(&path), API_TIMEOUT_MS, signal)
        .build()
        .map_err(|error| request_transport(error.to_string()))?;
    send_json(request).await
}

pub async fn update_library_item(
    id: &str,
    update: &revaro_core::library::ItemUpdate,
) -> Result<(), RequestError> {
    let request = api_request(Request::patch(&format!("/api/library/items/{id}")))
        .json(update)
        .map_err(|e| request_transport(e.to_string()))?;
    send_empty(request).await
}

pub async fn fetch_selection_state(
    file_ids: &[String],
) -> Result<Vec<revaro_core::library::SelectionItemState>, RequestError> {
    let request = api_request(Request::post("/api/library/selection-state"))
        .json(&revaro_core::library::SelectionStateRequest {
            file_ids: file_ids.to_vec(),
        })
        .map_err(|e| request_transport(e.to_string()))?;
    send_json(request).await
}

pub async fn fetch_collections() -> Result<Vec<revaro_core::library::Collection>, RequestError> {
    get_json("/api/library/collections").await
}

pub async fn create_collection(
    name: &str,
    kind: &str,
    file_ids: Vec<String>,
) -> Result<revaro_core::library::Collection, RequestError> {
    let request = api_request(Request::post("/api/library/collections"))
        .json(&revaro_core::library::CreateCollection {
            name: name.to_owned(),
            kind: kind.to_owned(),
            file_ids,
        })
        .map_err(|e| request_transport(e.to_string()))?;
    send_json(request).await
}

pub async fn collection_members(
    collection: &str,
    file_ids: Vec<String>,
    add: bool,
) -> Result<(), RequestError> {
    let path = format!("/api/library/collections/{collection}/items");
    let builder = if add {
        Request::put(&path)
    } else {
        Request::delete(&path)
    };
    let request = api_request(builder)
        .json(&revaro_core::library::CollectionMembers { file_ids })
        .map_err(|e| request_transport(e.to_string()))?;
    send_empty(request).await
}

pub async fn favorite_batch(file_ids: Vec<String>, favorite: bool) -> Result<(), RequestError> {
    let request = api_request(Request::patch("/api/library/favorites"))
        .json(&revaro_core::library::FavoriteBatch { file_ids, favorite })
        .map_err(|e| request_transport(e.to_string()))?;
    send_empty(request).await
}

pub async fn delete_collection(id: &str) -> Result<(), RequestError> {
    send_empty(
        api_request(Request::delete(&format!("/api/library/collections/{id}")))
            .build()
            .map_err(|e| request_transport(e.to_string()))?,
    )
    .await
}

pub const SHARE_PAGE_SIZE: i64 = 200;

pub struct SharePage {
    pub items: Vec<revaro_core::features::ShareEntry>,
    pub has_next: bool,
}

/// Sign in, mapping a non-2xx answer to a decoded [`RequestError`].
pub async fn login(request: &LoginRequest) -> Result<Session, RequestError> {
    let request = api_request(Request::post("/api/auth/login"))
        .json(request)
        .map_err(|error| login_transport(error.to_string()))?;
    send_json_with_transport(request, login_transport).await
}

/// End the session. Failures are ignored: the shell clears local state anyway.
pub async fn logout() {
    let _ = api_request(Request::post("/api/auth/logout")).send().await;
}

/// Change the signed-in user's login name.
pub async fn change_username(request: &ChangeUsernameRequest) -> Result<(), RequestError> {
    patch_empty("/api/profile/username", request).await
}

/// Change the signed-in user's password.
pub async fn change_password(request: &ChangePasswordRequest) -> Result<(), RequestError> {
    patch_empty("/api/auth/password", request).await
}

/// Read the administrator's TOTP state.
pub async fn fetch_totp_status() -> Result<TotpStatus, RequestError> {
    get_json("/api/auth/totp").await
}

/// Begin TOTP enrollment and return the secret and QR data URL.
pub async fn begin_totp_setup(request: &PasswordRequest) -> Result<TotpSetup, RequestError> {
    post_json("/api/auth/totp/setup", request).await
}

/// Confirm TOTP enrollment and receive one-time recovery codes.
pub async fn enable_totp(request: &PasswordCodeRequest) -> Result<TotpRecovery, RequestError> {
    post_json("/api/auth/totp/enable", request).await
}

/// Generate a replacement set of recovery codes.
pub async fn regenerate_totp_recovery_codes(
    request: &PasswordCodeRequest,
) -> Result<TotpRecovery, RequestError> {
    post_json("/api/auth/totp/recovery-codes", request).await
}

/// Disable TOTP after re-verifying the password and second factor.
pub async fn disable_totp(request: &PasswordCodeRequest) -> Result<(), RequestError> {
    delete_json_empty("/api/auth/totp", request).await
}

/// Store a validated avatar data URL.
pub async fn update_avatar(request: &AvatarRequest) -> Result<(), RequestError> {
    put_empty("/api/profile/avatar", request).await
}

/// Remove the stored avatar.
pub async fn delete_avatar() -> Result<(), RequestError> {
    delete_empty("/api/profile/avatar").await
}

/// A transport failure (offline, DNS, malformed body) carries no HTTP status.
fn login_transport(message: String) -> RequestError {
    RequestError {
        status: 0,
        code: None,
        message,
    }
}

/// Fetch and decode a JSON endpoint using the shared error envelope.
async fn get_json<T>(path: &str) -> Result<T, RequestError>
where
    T: serde::de::DeserializeOwned,
{
    let request = api_request(Request::get(path))
        .build()
        .map_err(|error| request_transport(error.to_string()))?;
    send_json(request).await
}

async fn get_json_with_timeout<T>(path: &str, timeout_ms: u32) -> Result<T, RequestError>
where
    T: serde::de::DeserializeOwned,
{
    let request = api_request_with_timeout(Request::get(path), timeout_ms, None)
        .build()
        .map_err(|error| request_transport(error.to_string()))?;
    send_json(request).await
}

pub(crate) async fn post_json<B, T>(path: &str, body: &B) -> Result<T, RequestError>
where
    B: serde::Serialize,
    T: serde::de::DeserializeOwned,
{
    let request = api_request(Request::post(path))
        .json(body)
        .map_err(|error| request_transport(error.to_string()))?;
    send_json(request).await
}

pub(crate) async fn post_empty<B>(path: &str, body: &B) -> Result<(), RequestError>
where
    B: serde::Serialize,
{
    let request = api_request(Request::post(path))
        .json(body)
        .map_err(|error| request_transport(error.to_string()))?;
    send_empty(request).await
}

pub(crate) async fn put_json<B, T>(path: &str, body: &B) -> Result<T, RequestError>
where
    B: serde::Serialize,
    T: serde::de::DeserializeOwned,
{
    let request = api_request(Request::put(path))
        .json(body)
        .map_err(|error| request_transport(error.to_string()))?;
    send_json(request).await
}

pub(crate) async fn put_empty<B>(path: &str, body: &B) -> Result<(), RequestError>
where
    B: serde::Serialize,
{
    let request = api_request(Request::put(path))
        .json(body)
        .map_err(|error| request_transport(error.to_string()))?;
    send_empty(request).await
}

pub(crate) async fn patch_empty<B>(path: &str, body: &B) -> Result<(), RequestError>
where
    B: serde::Serialize,
{
    let request = api_request(Request::patch(path))
        .json(body)
        .map_err(|error| request_transport(error.to_string()))?;
    send_empty(request).await
}

pub(crate) async fn delete_empty(path: &str) -> Result<(), RequestError> {
    let request = api_request(Request::delete(path))
        .build()
        .map_err(|error| request_transport(error.to_string()))?;
    send_empty(request).await
}

pub(crate) async fn delete_json_empty<B>(path: &str, body: &B) -> Result<(), RequestError>
where
    B: serde::Serialize,
{
    let request = api_request(Request::delete(path))
        .json(body)
        .map_err(|error| request_transport(error.to_string()))?;
    send_empty(request).await
}

/// Send an already encoded JSON request and decode its success body.
async fn send_json<T>(request: Request) -> Result<T, RequestError>
where
    T: serde::de::DeserializeOwned,
{
    send_json_with_transport(request, request_transport).await
}

async fn send_json_with_transport<T>(
    request: Request,
    transport_error: fn(String) -> RequestError,
) -> Result<T, RequestError>
where
    T: serde::de::DeserializeOwned,
{
    let response = request
        .send()
        .await
        .map_err(|error| transport_error(error.to_string()))?;
    if response.ok() {
        return response
            .json::<T>()
            .await
            .map_err(|error| transport_error(error.to_string()));
    }
    Err(decode_request_error(response).await)
}

/// Send a request whose successful response has no body.
async fn send_empty(request: Request) -> Result<(), RequestError> {
    let response = request
        .send()
        .await
        .map_err(|error| request_transport(error.to_string()))?;
    if response.ok() {
        return Ok(());
    }
    Err(decode_request_error(response).await)
}

/// Decode the shared error envelope from a non-successful response.
async fn decode_request_error(response: gloo_net::http::Response) -> RequestError {
    let status = response.status();
    match response.json::<ErrorEnvelope>().await {
        Ok(envelope) => RequestError {
            status,
            code: envelope.error.code,
            message: envelope.error.message,
        },
        Err(_) => RequestError {
            status,
            code: None,
            message: format!("请求失败 ({status})"),
        },
    }
}

fn request_transport(message: String) -> RequestError {
    RequestError {
        status: 0,
        code: None,
        // `fetch()` rejects with an Error whose browser-facing message is
        // `Failed to fetch`; gloo's Display implementation includes the JS
        // constructor name (`TypeError: ...`). The Vue client surfaced only
        // `error.message`, so remove that runtime prefix before it reaches a
        // user-facing toast.
        message: message
            .strip_prefix("TypeError: ")
            .unwrap_or(&message)
            .to_owned(),
    }
}

/// Apply the old Vue client's same-origin cookie policy and cancellation
/// boundary to every JSON request. A zero timeout intentionally means
/// "caller-controlled/no timeout", as used by upload verification.
///
/// `AbortSignal::any` preserves the upload controller's explicit cancellation
/// while still preventing a hung commit from remaining pending forever. The
/// timeout signal is owned by the browser request after this builder is
/// consumed, so it is safe for the local Rust value to be dropped here.
fn api_request(builder: RequestBuilder) -> RequestBuilder {
    api_request_with_timeout(builder, API_TIMEOUT_MS, None)
}

fn api_request_with_timeout(
    builder: RequestBuilder,
    timeout_ms: u32,
    caller_signal: Option<&AbortSignal>,
) -> RequestBuilder {
    let builder = builder.credentials(RequestCredentials::SameOrigin);
    if timeout_ms == 0 {
        return if let Some(signal) = caller_signal {
            builder.abort_signal(Some(signal))
        } else {
            builder
        };
    }
    let timeout_signal = AbortSignal::timeout_with_u32(timeout_ms);
    let signal = if let Some(caller_signal) = caller_signal {
        let signals = js_sys::Array::new();
        signals.push(caller_signal);
        signals.push(&timeout_signal);
        AbortSignal::any(&signals.into())
    } else {
        timeout_signal
    };
    builder.abort_signal(Some(&signal))
}

pub(crate) mod books;
pub(crate) mod files;
pub(crate) mod luneri;
pub(crate) mod music;
pub(crate) mod videos;
