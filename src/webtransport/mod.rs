//! WebTransport over HTTP/3 support.
//!
//! On native servers with HTTP/3 enabled (`http-kit-h3`), WebTransport sessions
//! share the HTTP/3 server's UDP port, TLS certificate, router, middleware, and
//! per-core `compio` serving threads. On serverless and WebAssembly targets
//! whose hosts do not expose WebTransport server APIs, the router and types
//! compile unchanged and upgrade requests return `501 Not Implemented`.
//!
//! # Quick Start
//!
//! ```no_run
//! use skyzen::routing::{CreateRouteNode, Route};
//!
//! let routes = Route::new((
//!     "/wt".wt(|session| async move {
//!         while let Ok((mut send, mut recv)) = session.accept_bi().await {
//!             while let Some(chunk) = recv.read_chunk(64 * 1024).await? {
//!                 send.write_chunk(chunk).await?;
//!             }
//!             send.finish().await?;
//!         }
//!         Ok::<_, skyzen::webtransport::WebTransportError>(())
//!     }),
//! ));
//! ```

use core::{fmt, future::Future};

pub use http_kit::wt::{
    CloseInfo, CongestionControl, WebTransportConfig, HEADER_WT_AVAILABLE_PROTOCOLS,
    HEADER_WT_PROTOCOL, PROTOCOL_WEBTRANSPORT,
};
use http_kit::{
    header::{HeaderName, HeaderValue},
    Method, Request, Response, StatusCode,
};
use skyzen_core::{Extractor, HttpError, Responder};

#[cfg(not(target_arch = "wasm32"))]
pub use http_kit_h3::{
    WebTransportSession, WtError as WebTransportError, WtRecvStream as RecvStream,
    WtSendStream as SendStream,
};

#[cfg(target_arch = "wasm32")]
mod unsupported;
#[cfg(target_arch = "wasm32")]
pub use unsupported::{RecvStream, SendStream, WebTransportError, WebTransportSession};

/// Application close code sent when a WebTransport session handler returns an
/// error, mirroring HTTP `500` and WebSocket `1011`.
pub const INTERNAL_ERROR_CODE: u32 = 1011;

mod sealed {
    pub trait Sealed {}
}

/// What a WebTransport session handler is allowed to return.
///
/// Implemented for `()` and for `Result<(), E>` where `E` converts into a boxed
/// `std::error::Error + Send + Sync` (including [`WebTransportError`],
/// `std::io::Error`, and [`skyzen::Error`](crate::Error)).
pub trait IntoWebTransportOutcome: sealed::Sealed {
    /// Convert the handler's return value into an outcome.
    ///
    /// # Errors
    ///
    /// Returns the error produced by the session handler.
    fn into_outcome(self) -> Result<(), Box<dyn std::error::Error + Send + Sync>>;
}

impl sealed::Sealed for () {}

impl IntoWebTransportOutcome for () {
    fn into_outcome(self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        Ok(())
    }
}

impl<E: Into<Box<dyn std::error::Error + Send + Sync>>> sealed::Sealed for Result<(), E> {}

impl<E: Into<Box<dyn std::error::Error + Send + Sync>>> IntoWebTransportOutcome for Result<(), E> {
    fn into_outcome(self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.map_err(Into::into)
    }
}

/// Errors produced while validating or upgrading a WebTransport request.
#[derive(Debug)]
pub enum WebTransportUpgradeError {
    /// WebTransport requires HTTP/3 Extended `CONNECT`.
    MethodNotAllowed,
    /// `:protocol` was absent or did not name `"webtransport"`.
    InvalidProtocol,
    /// The underlying server or host platform does not expose WebTransport.
    UpgradeUnavailable,
}

impl fmt::Display for WebTransportUpgradeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MethodNotAllowed => {
                f.write_str("WebTransport requires an HTTP/3 Extended CONNECT request")
            }
            Self::InvalidProtocol => f.write_str(
                "Invalid or missing :protocol pseudo-header (expected \"webtransport\")",
            ),
            Self::UpgradeUnavailable => {
                f.write_str("WebTransport upgrade is not available on this server or target")
            }
        }
    }
}

impl std::error::Error for WebTransportUpgradeError {}

impl HttpError for WebTransportUpgradeError {
    fn status(&self) -> StatusCode {
        match self {
            Self::MethodNotAllowed => StatusCode::METHOD_NOT_ALLOWED,
            Self::InvalidProtocol => StatusCode::BAD_REQUEST,
            Self::UpgradeUnavailable => StatusCode::NOT_IMPLEMENTED,
        }
    }
}

/// Parses an RFC 8941 Structured Field List of Strings from
/// `wt-available-protocols` (e.g. `"chat", "v2"`).
#[cfg(not(target_arch = "wasm32"))]
fn parse_available_protocols(headers: &http_kit::header::HeaderMap) -> Vec<String> {
    let mut protocols = Vec::new();
    for value in headers.get_all(HEADER_WT_AVAILABLE_PROTOCOLS) {
        let Ok(text) = value.to_str() else {
            continue;
        };
        for item in text.split(',') {
            let token = item.trim();
            let stripped = token
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(token)
                .trim();
            if !stripped.is_empty() {
                protocols.push(stripped.to_owned());
            }
        }
    }
    protocols
}

/// Extractor that validates a WebTransport Extended `CONNECT` request and
/// produces a [`WebTransportUpgradeResponder`] via [`on_upgrade`](Self::on_upgrade).
pub struct WebTransportUpgrade {
    requested_protocols: Vec<String>,
    selected_protocol: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    request: http_kit_h3::WebTransportRequest,
}

impl fmt::Debug for WebTransportUpgrade {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebTransportUpgrade")
            .field("requested_protocols", &self.requested_protocols)
            .field("selected_protocol", &self.selected_protocol)
            .finish_non_exhaustive()
    }
}

impl WebTransportUpgrade {
    /// Subprotocols offered by the client in `wt-available-protocols`.
    #[must_use]
    pub fn requested_protocols(&self) -> &[String] {
        &self.requested_protocols
    }

    /// The subprotocol chosen by [`protocols`](Self::protocols), if any.
    #[must_use]
    pub fn selected_protocol(&self) -> Option<&str> {
        self.selected_protocol.as_deref()
    }

    /// Selects the first subprotocol from `supported` that the client offered
    /// and echoes it in the `wt-protocol` response header.
    #[must_use]
    pub fn protocols<I, S>(mut self, supported: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for candidate in supported {
            let name = candidate.as_ref();
            if self.requested_protocols.iter().any(|p| p == name) {
                self.selected_protocol = Some(name.to_owned());
                break;
            }
        }
        self
    }

    /// Accepts the WebTransport session and schedules `callback` to run once
    /// the `200 OK` response head is queued.
    #[must_use]
    pub fn on_upgrade<F, Fut>(self, callback: F) -> WebTransportUpgradeResponder
    where
        F: FnOnce(WebTransportSession) -> Fut + Send + 'static,
        Fut: Future + 'static,
        Fut::Output: IntoWebTransportOutcome + 'static,
    {
        #[cfg(not(target_arch = "wasm32"))]
        let state = std::sync::Mutex::new(Some((self.request, WebTransportTask::new(callback))));
        #[cfg(target_arch = "wasm32")]
        let _ = callback;

        WebTransportUpgradeResponder {
            selected_protocol: self.selected_protocol,
            #[cfg(not(target_arch = "wasm32"))]
            state,
        }
    }
}

impl Extractor for WebTransportUpgrade {
    type Error = WebTransportUpgradeError;

    #[cfg(not(target_arch = "wasm32"))]
    fn extract(request: &mut Request) -> impl Future<Output = Result<Self, Self::Error>> + Send {
        let result = (|| {
            if request.method() != Method::CONNECT {
                return Err(WebTransportUpgradeError::MethodNotAllowed);
            }
            let is_wt_proto = request
                .extensions()
                .get::<skyzen_core::upgrade::ConnectProtocol>()
                .is_some_and(|p| p.as_str() == PROTOCOL_WEBTRANSPORT)
                || request
                    .extensions()
                    .get::<http_kit_h3::ConnectProtocol>()
                    .is_some_and(|p| p.as_str() == PROTOCOL_WEBTRANSPORT);
            if !is_wt_proto {
                return Err(WebTransportUpgradeError::InvalidProtocol);
            }
            let wt_request = request
                .extensions_mut()
                .remove::<http_kit_h3::WebTransportRequest>()
                .ok_or(WebTransportUpgradeError::UpgradeUnavailable)?;
            let requested_protocols = parse_available_protocols(request.headers());
            Ok(Self {
                requested_protocols,
                selected_protocol: None,
                request: wt_request,
            })
        })();
        core::future::ready(result)
    }

    #[cfg(target_arch = "wasm32")]
    fn extract(request: &mut Request) -> impl Future<Output = Result<Self, Self::Error>> + Send {
        let result = if request.method() == Method::CONNECT {
            Err(WebTransportUpgradeError::UpgradeUnavailable)
        } else {
            Err(WebTransportUpgradeError::MethodNotAllowed)
        };
        core::future::ready(result)
    }
}

/// [`Responder`] returned from [`WebTransportUpgrade::on_upgrade`].
pub struct WebTransportUpgradeResponder {
    selected_protocol: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    state: std::sync::Mutex<Option<(http_kit_h3::WebTransportRequest, WebTransportTask)>>,
}

impl fmt::Debug for WebTransportUpgradeResponder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebTransportUpgradeResponder")
            .field("selected_protocol", &self.selected_protocol)
            .finish_non_exhaustive()
    }
}

impl Responder for WebTransportUpgradeResponder {
    type Error = WebTransportUpgradeError;

    fn respond_to(
        mut self,
        _request: &Request,
        response: &mut Response,
    ) -> Result<(), Self::Error> {
        *response.status_mut() = StatusCode::OK;
        if let Some(protocol) = self.selected_protocol.take() {
            let quoted = format!("\"{protocol}\"");
            if let Ok(value) = HeaderValue::from_str(&quoted) {
                response
                    .headers_mut()
                    .insert(HeaderName::from_static(HEADER_WT_PROTOCOL), value);
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (wt_request, task) = self
                .state
                .into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .ok_or(WebTransportUpgradeError::UpgradeUnavailable)?;
            let (accepted, pending) = wt_request.accept();
            response.extensions_mut().insert(accepted);
            response
                .extensions_mut()
                .insert(OnWebTransportUpgrade::new(pending, task));
            Ok(())
        }
        #[cfg(target_arch = "wasm32")]
        {
            Err(WebTransportUpgradeError::UpgradeUnavailable)
        }
    }
}

/// Build the request handler `.wt()` registers: extract [`WebTransportUpgrade`]
/// and run `session` on the established [`WebTransportSession`].
pub fn session_handler<F, Fut>(
    session: F,
) -> impl Fn(WebTransportUpgrade) -> core::future::Ready<WebTransportUpgradeResponder> + Clone + 'static
where
    F: Fn(WebTransportSession) -> Fut + Clone + Send + 'static,
    Fut: Future + 'static,
    Fut::Output: IntoWebTransportOutcome + 'static,
{
    move |upgrade: WebTransportUpgrade| {
        let session = session.clone();
        core::future::ready(upgrade.on_upgrade(session))
    }
}

#[cfg(not(target_arch = "wasm32"))]
type LocalSessionFuture = core::pin::Pin<
    Box<dyn Future<Output = Result<(), Box<dyn std::error::Error + Send + Sync>>> + 'static>,
>;

#[cfg(not(target_arch = "wasm32"))]
type SessionCallback = Box<dyn FnOnce(WebTransportSession) -> LocalSessionFuture + Send + 'static>;

#[cfg(not(target_arch = "wasm32"))]
struct WebTransportTask(SessionCallback);

#[cfg(not(target_arch = "wasm32"))]
impl WebTransportTask {
    fn new<F, Fut>(callback: F) -> Self
    where
        F: FnOnce(WebTransportSession) -> Fut + Send + 'static,
        Fut: Future + 'static,
        Fut::Output: IntoWebTransportOutcome + 'static,
    {
        Self(Box::new(move |session| {
            Box::pin(async move { callback(session).await.into_outcome() })
        }))
    }
}

/// Response extension handing an accepted WebTransport session callback to the
/// HTTP/3 server loop (`src/runtime/native/http3.rs`).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
pub(crate) struct OnWebTransportUpgrade {
    inner: std::sync::Arc<
        std::sync::Mutex<Option<(http_kit_h3::WebTransportPending, WebTransportTask)>>,
    >,
}

#[cfg(not(target_arch = "wasm32"))]
impl fmt::Debug for OnWebTransportUpgrade {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OnWebTransportUpgrade")
            .finish_non_exhaustive()
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl OnWebTransportUpgrade {
    fn new(pending: http_kit_h3::WebTransportPending, task: WebTransportTask) -> Self {
        Self {
            inner: std::sync::Arc::new(std::sync::Mutex::new(Some((pending, task)))),
        }
    }

    /// Awaits session activation and drives the session callback to completion,
    /// closing the session with [`INTERNAL_ERROR_CODE`] if the handler returns
    /// an error.
    pub(crate) async fn run(self) {
        let taken = self
            .inner
            .lock()
            .expect("OnWebTransportUpgrade mutex poisoned")
            .take();
        let Some((pending, task)) = taken else {
            return;
        };
        let session = match pending.ready().await {
            Ok(session) => session,
            Err(error) => {
                tracing::debug!("WebTransport session did not activate: {error}");
                return;
            }
        };
        let handle = session.clone();
        if let Err(error) = (task.0)(session).await {
            tracing::error!("WebTransport session failed: {error}");
            handle.close(INTERNAL_ERROR_CODE, "internal error");
        }
    }
}
