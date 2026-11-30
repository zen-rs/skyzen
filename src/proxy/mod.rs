//! A reverse-proxy endpoint: requests that reach it are forwarded to one upstream origin, and its
//! answers streamed back.
//!
//! An [`Upstream`] is the recipe: where requests go, how connections to it are made, and how the
//! forwarded messages are rewritten. It is `Send + Sync`, built once and handed to every serving
//! thread. A [`Proxy`] is what one thread serves with: the endpoint, over a connection pool that
//! lives on that thread and is never shared with another.
//!
//! ```rust,no_run
//! use skyzen::{
//!     proxy::{Proxy, Upstream},
//!     routing::{CreateRouteNode, Route, Router},
//!     runtime::ServingThread,
//! };
//!
//! // Once, before the serving threads start.
//! let upstream = Upstream::new(&"http://127.0.0.1:9000/v1".parse()?)?;
//!
//! // On each serving thread, inside the endpoint factory, from the thread it is handed.
//! let router = |thread: &ServingThread| -> Router {
//!     Route::new(("/api".mount(Proxy::new(&upstream, thread)),)).build()
//! };
//! // `/api/users?page=2` is forwarded as `http://127.0.0.1:9000/v1/users?page=2`.
//! # let _ = router;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! What a forwarded request carries:
//!
//! - The hop-by-hop fields (RFC 9110 §7.6.1) are removed in both directions, `Connection` and
//!   whatever it nominates included.
//! - `Host` names the upstream, unless [`Upstream::preserve_host`] keeps the client's.
//! - The connection's peer is recorded as a `Forwarded` element (RFC 7239), with the `Host` the
//!   client asked for and, where the request carries it, its scheme. The forwarding fields the
//!   request arrived with — `Forwarded`, `X-Forwarded-*`, `X-Real-IP`, `CF-Connecting-IP` — are
//!   kept and extended only when a [`TrustedProxies`] layer vouches for the peer; from any other
//!   peer they are a client's claim and are removed.
//! - `Via` records this hop in both directions (RFC 9110 §7.6.3).
//!
//! Bodies are streamed in both directions, frame by frame as each side reads, so neither is ever
//! held whole and a slow reader on one side slows the writer on the other. Trailer fields cross
//! with them: a request's go upstream as chunked trailers, and a response's reach the client when
//! it asked for them with `TE: trailers`; a response that brings trailers to a client that did not
//! ends with [`ProxyError::TrailersNotAccepted`] rather than losing them.
//!
//! On Linux, where both connections are plain sockets or kernel TLS ones, the bytes of an HTTP/1.1
//! body and of the tunnel below never enter user space: they are spliced from one socket to the
//! other through a pipe. Elsewhere, and over a TLS session in user space, they are copied.
//!
//! A request that asks to switch protocols (`Connection: upgrade` with `Upgrade`, a WebSocket
//! handshake for one) keeps those two fields on its way upstream when its connection can be handed
//! over, which is an HTTP/1.1 one. When the upstream answers `101 Switching Protocols`, the
//! client's connection and the upstream's are joined into one tunnel until both sides close; any
//! other answer is returned as it is. On a connection that cannot switch (an HTTP/2 or HTTP/3
//! stream), the request goes upstream without them, as an intermediary that does not take part in
//! an upgrade sends it (RFC 9110 §7.8). `CONNECT` is refused with [`ProxyError::Connect`].

mod body;
mod headers;
mod pool;
mod tunnel;

use std::{borrow::Borrow, fmt, rc::Rc, sync::Arc, time::Duration};

use executor_core::LocalExecutor;
use http::{
    uri::{Authority, PathAndQuery},
    Method, Version,
};
use zenwave::{
    backend::{NativeBackend, NativeIo, NativeResolve, Upgrade},
    dns::Getaddrinfo,
    Timeouts,
};

pub use pool::{HealthCheck, LoadBalance, PassiveHealth, RetryPolicy};
/// The connection settings a [`Transport`] is built from.
pub use zenwave::transport;
/// How connections to an upstream are made: trusted roots, a forward proxy, a unix socket.
pub use zenwave::Transport;

use crate::{
    extract::TrustedProxies,
    header::{self, HeaderMap, HeaderValue},
    runtime::ServingThread,
    Body, Endpoint, Request, Response, StatusCode, Uri,
};
use headers::{ForwardedElement, ViaMember};
use pool::{PoolState, Target};
use skyzen_core::{upgrade::UpgradeAvailable, PeerAddr};

/// The pseudonym a proxy records itself under in `Via` until [`Upstream::via`] names another.
const DEFAULT_PSEUDONYM: &str = "skyzen";

/// Where a [`Proxy`] forwards to, and how.
///
/// Built once and cloned into every serving thread, where [`Proxy::new`] turns it into that
/// thread's endpoint.
#[derive(Clone)]
pub struct Upstream {
    targets: Vec<Target>,
    load_balance: LoadBalance,
    passive_health: Option<PassiveHealth>,
    health_check: Option<HealthCheck>,
    retry_policy: Option<RetryPolicy>,
    connect_timeout: Option<Duration>,
    request_timeout: Option<Duration>,
    body_idle_timeout: Option<Duration>,
    transport: Transport,
    pseudonym: String,
    preserve_host: bool,
}

impl fmt::Debug for Upstream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Upstream")
            .field("targets", &self.targets)
            .field("load_balance", &self.load_balance)
            .field("passive_health", &self.passive_health)
            .field("health_check", &self.health_check)
            .field("retry_policy", &self.retry_policy)
            .field("connect_timeout", &self.connect_timeout)
            .field("request_timeout", &self.request_timeout)
            .field("body_idle_timeout", &self.body_idle_timeout)
            .field("pseudonym", &self.pseudonym)
            .field("preserve_host", &self.preserve_host)
            .finish_non_exhaustive()
    }
}

/// Why an [`Upstream`] cannot be built.
#[skyzen::error(status = StatusCode::INTERNAL_SERVER_ERROR)]
pub enum UpstreamError {
    /// The upstream pool was given no origins.
    #[error("upstream pool must contain at least one origin")]
    EmptyPool,
    /// The upstream URI's scheme is neither `http` nor `https`.
    #[error("upstream `{0}` must use `http` or `https`")]
    Scheme(String),
    /// The upstream URI names no host.
    #[error("upstream `{0}` names no host")]
    MissingAuthority(String),
    /// The upstream URI carries a query, which a forwarded request's own query has no place beside.
    #[error("upstream `{0}` carries a query; only a path prefix can be prepended to a request")]
    Query(String),
    /// The `Via` pseudonym is not an RFC 9110 token.
    #[error("`{0}` is not a token, so it cannot be a `Via` pseudonym")]
    Pseudonym(String),
    /// The default transport could not be built (the system trust store failed to load).
    #[error("the upstream transport cannot be built: {0}")]
    Transport(#[from] zenwave::Error),
}

impl Upstream {
    /// Forward to `uri`: its scheme and authority name the origin, and its path, if any, is the
    /// prefix every forwarded path is appended to.
    ///
    /// Connections go straight to the origin over the platform's trust store; the system's forward
    /// proxy settings, which are for outbound traffic, are not followed. [`Upstream::transport`]
    /// replaces that.
    ///
    /// # Errors
    ///
    /// The URI is not an `http` or `https` URI with a host and no query, or the platform's trust
    /// store cannot be loaded.
    pub fn new(uri: &Uri) -> Result<Self, UpstreamError> {
        Self::pool([uri])
    }

    /// Forward to a pool of origin URIs, distributed according to [`Upstream::load_balance`]
    /// (round-robin by default).
    ///
    /// Every URI is validated the same way as [`Upstream::new`]: `http` or `https`, with a host
    /// and no query.
    ///
    /// # Errors
    ///
    /// `uris` is empty, any URI is invalid, or the platform's trust store cannot be loaded.
    pub fn pool<I>(uris: I) -> Result<Self, UpstreamError>
    where
        I: IntoIterator,
        I::Item: Borrow<Uri>,
    {
        let targets = uris
            .into_iter()
            .map(|uri| Target::parse(uri.borrow()))
            .collect::<Result<Vec<_>, _>>()?;
        if targets.is_empty() {
            return Err(UpstreamError::EmptyPool);
        }
        let transport = Transport::builder()
            .proxy(transport::Proxy::none())
            .build()?;
        Ok(Self {
            targets,
            load_balance: LoadBalance::default(),
            passive_health: None,
            health_check: None,
            retry_policy: None,
            connect_timeout: None,
            request_timeout: None,
            body_idle_timeout: None,
            transport,
            pseudonym: DEFAULT_PSEUDONYM.to_owned(),
            preserve_host: false,
        })
    }

    /// Set how requests are distributed across multiple origins (default: [`LoadBalance::RoundRobin`]).
    #[must_use]
    pub const fn load_balance(mut self, strategy: LoadBalance) -> Self {
        self.load_balance = strategy;
        self
    }

    /// Enable passive outlier ejection on consecutive failures.
    #[must_use]
    pub const fn passive_health(mut self, policy: PassiveHealth) -> Self {
        self.passive_health = Some(policy);
        self
    }

    /// Enable periodic active HTTP health probing for each origin.
    #[must_use]
    pub fn health_check(mut self, check: HealthCheck) -> Self {
        self.health_check = Some(check);
        self
    }

    /// Enable idempotent retries for empty-body requests on failure before a response is committed.
    #[must_use]
    pub const fn retries(mut self, policy: RetryPolicy) -> Self {
        self.retry_policy = Some(policy);
        self
    }

    /// Set the upstream connection establishment timeout (`504 Gateway Timeout` on expiry).
    #[must_use]
    pub const fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = Some(timeout);
        self
    }

    /// Set the upstream response-head timeout (`504 Gateway Timeout` on expiry).
    #[must_use]
    pub const fn request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = Some(timeout);
        self
    }

    /// Set the per-read idle timeout for streaming upstream response bodies.
    #[must_use]
    pub const fn body_idle_timeout(mut self, timeout: Duration) -> Self {
        self.body_idle_timeout = Some(timeout);
        self
    }

    /// Make connections to the upstream through `transport`: extra trusted roots for a private
    /// CA, a forward proxy, a unix domain socket.
    #[must_use]
    pub fn transport(mut self, transport: Transport) -> Self {
        self.transport = transport;
        self
    }

    /// Record this proxy in `Via` as `pseudonym` (`skyzen` until set).
    ///
    /// # Errors
    ///
    /// `pseudonym` is not an RFC 9110 token.
    pub fn via(mut self, pseudonym: &str) -> Result<Self, UpstreamError> {
        if !headers::is_token(pseudonym) {
            return Err(UpstreamError::Pseudonym(pseudonym.to_owned()));
        }
        pseudonym.clone_into(&mut self.pseudonym);
        Ok(self)
    }

    /// Forward the `Host` the client asked for instead of the upstream's authority, for an origin
    /// that serves several virtual hosts.
    #[must_use]
    pub const fn preserve_host(mut self) -> Self {
        self.preserve_host = true;
        self
    }

    /// Per-request timeouts configured on this upstream, if any.
    fn timeouts(&self) -> Option<Timeouts> {
        if self.connect_timeout.is_none()
            && self.request_timeout.is_none()
            && self.body_idle_timeout.is_none()
        {
            return None;
        }
        let mut timeouts = Timeouts::default();
        if let Some(connect) = self.connect_timeout {
            timeouts = timeouts.with_connect(connect);
        }
        if let Some(request) = self.request_timeout {
            timeouts = timeouts.with_response_head(request);
        }
        if let Some(idle) = self.body_idle_timeout {
            timeouts = timeouts.with_body_idle(idle);
        }
        Some(timeouts)
    }
}

/// A reverse-proxy endpoint, forwarding every request to its [`Upstream`].
///
/// Its connections are pooled on the thread that built it, and clones share them; mount it with
/// [`CreateRouteNode::mount`](crate::routing::CreateRouteNode::mount) to forward everything
/// under a prefix.
#[derive(Clone)]
pub struct Proxy {
    upstream: Arc<Upstream>,
    /// The upstream pool, on the thread that built the proxy.
    client: NativeBackend,
    /// Per-thread load-balancing and health state shared across clones on this thread.
    pool: Rc<PoolState>,
}

impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Proxy")
            .field("upstream", &self.upstream)
            .field("pool", &self.pool)
            .finish_non_exhaustive()
    }
}

/// The target-independent parts of a forwarded request, prepared once per client request.
struct PreparedRequest {
    method: Method,
    path_and_query: Option<PathAndQuery>,
    headers: HeaderMap,
    body: Option<Body>,
    can_retry: bool,
}

impl Proxy {
    /// This proxy to `upstream` for `thread`, the compio thread whose router it joins.
    ///
    /// Its pool is built now, on `thread`'s runtime and with the shared settings of its driver, so
    /// upstream sockets follow the operator's zero-copy threshold and file table when the thread
    /// is one `#[skyzen::main]` serves, and the defaults on a compio thread of another host's.
    ///
    /// # Panics
    ///
    /// `thread` runs no compio runtime ([`ServingThread::without_compio`]), so there is no driver
    /// to dial with; on another runtime use [`Proxy::on_current_thread`].
    #[must_use]
    pub fn new(upstream: &Upstream, thread: &ServingThread) -> Self {
        let io = thread
            .compio()
            .expect(
                "Proxy::new needs a thread that runs compio; on another runtime use \
                 Proxy::on_current_thread",
            )
            .shared()
            .with_recv_ring(http_kit_io::compio::RecvRing::default());
        compio::runtime::Runtime::with_current(|runtime| {
            Self::on_current_thread(upstream, io, Getaddrinfo, runtime)
        })
    }

    /// This thread's proxy to `upstream`, its connections driven by `io`, the names it dials
    /// resolved by `resolver`, and spawned on `executor`; `io` and `executor` must belong to the
    /// runtime the current thread runs.
    pub fn on_current_thread<I, R, E>(upstream: &Upstream, io: I, resolver: R, executor: &E) -> Self
    where
        I: NativeIo,
        R: NativeResolve,
        E: LocalExecutor,
    {
        let upstream = Arc::new(upstream.clone());
        let client =
            NativeBackend::on_current_thread(upstream.transport.clone(), io, resolver, executor);
        let pool = PoolState::new(&upstream, &client, executor);
        Self {
            upstream,
            client,
            pool,
        }
    }

    /// Validate and rewrite the target-independent parts of `request`.
    fn prepare_forward(
        &self,
        request: &mut Request,
        accepts_trailers: bool,
    ) -> Result<PreparedRequest, ProxyError> {
        let settings = &*self.upstream;
        if request.method() == http::Method::CONNECT {
            return Err(ProxyError::Connect);
        }
        // The protocols the client offers to switch to, kept only where the server can hand its
        // connection over once the upstream switches.
        let offered =
            if headers::requests_upgrade(request.headers()) && UpgradeAvailable::is_set(request) {
                headers::upgrade_fields(request.headers())
            } else {
                Vec::new()
            };

        let version = request.version();
        let mut fields = request.headers().clone();
        headers::remove_hop_by_hop(&mut fields);
        let upgrade = !offered.is_empty();
        for protocol in offered {
            fields.append(header::UPGRADE, protocol);
        }
        if version == Version::HTTP_2 || version == Version::HTTP_3 {
            headers::fold_cookies(&mut fields);
        }

        // The host the client asked for: its `Host` field, or the authority an h2 or h3 request
        // carries in its target instead.
        let asked_host = match request.headers().get(header::HOST) {
            Some(host) => Some(host.to_str().map_err(|_| ProxyError::InvalidHost)?),
            None => request.uri().authority().map(Authority::as_str),
        };
        if settings.preserve_host {
            if let Some(host) = asked_host {
                let host = HeaderValue::try_from(host).map_err(|_| ProxyError::InvalidHost)?;
                fields.insert(header::HOST, host);
            }
        }

        let peer = PeerAddr::of(request).map(|peer| peer.ip());
        let trusted = peer.is_some_and(|peer| {
            request
                .extensions()
                .get::<TrustedProxies>()
                .is_some_and(|proxies| proxies.trusts(&peer))
        });
        let element = ForwardedElement {
            client: peer,
            host: asked_host,
            proto: request.uri().scheme_str(),
        };
        headers::record_forwarding(&mut fields, trusted, &element);
        fields.append(
            header::VIA,
            ViaMember {
                version,
                pseudonym: &settings.pseudonym,
            }
            .to_value(),
        );
        // `TE` and `Upgrade` are hop-by-hop themselves, so `Connection` nominates each this hop
        // sends (RFC 9110 §7.6.1).
        let connection = match (accepts_trailers, upgrade) {
            (true, true) => Some("te, upgrade"),
            (true, false) => Some("te"),
            (false, true) => Some("upgrade"),
            (false, false) => None,
        };
        if accepts_trailers {
            // This hop accepts trailers because the client does (RFC 9110 §10.1.4).
            fields.insert(header::TE, HeaderValue::from_static("trailers"));
        }
        if let Some(connection) = connection {
            fields.insert(header::CONNECTION, HeaderValue::from_static(connection));
        }

        let body = request
            .body_mut()
            .take()
            .map_err(|_| ProxyError::BodyConsumed)?;
        let can_retry = settings.retry_policy.is_some()
            && request.method().is_idempotent()
            && !upgrade
            && body.len() == Some(0);
        Ok(PreparedRequest {
            method: request.method().clone(),
            path_and_query: request.uri().path_and_query().cloned(),
            headers: fields,
            body: Some(body),
            can_retry,
        })
    }

    /// Build the forwarded request for `target` from `prepared`.
    fn build_attempt(
        &self,
        prepared: &mut PreparedRequest,
        target: &Target,
        is_last: bool,
    ) -> Result<Request, ProxyError> {
        let mut headers = if is_last {
            core::mem::take(&mut prepared.headers)
        } else {
            prepared.headers.clone()
        };
        if !self.upstream.preserve_host {
            let host = HeaderValue::try_from(target.authority.as_str())
                .expect("a parsed authority is a valid field value");
            headers.insert(header::HOST, host);
        }
        let body = if prepared.can_retry {
            Body::empty()
        } else {
            body::forward(
                prepared
                    .body
                    .take()
                    .expect("non-retryable request is sent once"),
                false,
                None,
            )
        };
        let mut forwarded = Request::new(body);
        *forwarded.method_mut() = prepared.method.clone();
        *forwarded.uri_mut() = target.request_uri(prepared.path_and_query.as_ref())?;
        *forwarded.version_mut() = Version::HTTP_11;
        *forwarded.headers_mut() = headers;
        if let Some(timeouts) = self.upstream.timeouts() {
            forwarded.extensions_mut().insert(timeouts);
        }
        Ok(forwarded)
    }

    /// The response to send the client, built from the one the upstream sent.
    fn returned_response(
        &self,
        mut response: Response,
        accepts_trailers: bool,
        guard: Option<pool::InFlightGuard>,
    ) -> Response {
        // The backend hands over a switched connection only for the upgrade this proxy forwarded.
        let switched = Upgrade::on(&mut response);
        let chunked = headers::is_chunked(response.headers());
        let version = response.version();
        let protocols = if switched.is_some() {
            headers::upgrade_fields(response.headers())
        } else {
            Vec::new()
        };
        let fields = response.headers_mut();
        headers::remove_hop_by_hop(fields);
        if let Some(upgrade) = switched {
            // The switch is this hop's too: it names the protocol it switched to.
            for protocol in protocols {
                fields.append(header::UPGRADE, protocol);
            }
            fields.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
            response.extensions_mut().insert(tunnel::session(upgrade));
        }
        let fields = response.headers_mut();
        fields.append(
            header::VIA,
            ViaMember {
                version,
                pseudonym: &self.upstream.pseudonym,
            }
            .to_value(),
        );
        // Only a chunked HTTP/1.1 body or an HTTP/2 / HTTP/3 stream may end in trailers.
        let may_carry_trailers =
            chunked || version == Version::HTTP_2 || version == Version::HTTP_3;
        let body = core::mem::replace(response.body_mut(), Body::empty());
        *response.body_mut() = body::forward(body, may_carry_trailers && !accepts_trailers, guard);
        response
    }
}

impl Endpoint for Proxy {
    type Error = ProxyError;

    async fn respond(&mut self, request: &mut Request) -> Result<Response, Self::Error> {
        let accepts_trailers = headers::accepts_trailers(request.headers());
        let mut prepared = self.prepare_forward(request, accepts_trailers)?;
        let max_attempts = if prepared.can_retry {
            self.upstream
                .retry_policy
                .map_or(1, RetryPolicy::max_attempts)
        } else {
            1
        };
        let mut tried = vec![false; self.upstream.targets.len()];

        for attempt in 0..max_attempts {
            let target_idx = self
                .pool
                .select(self.upstream.load_balance, &tried)
                .unwrap_or_else(|| {
                    tried.fill(false);
                    self.pool
                        .select(self.upstream.load_balance, &tried)
                        .expect("pool is non-empty")
                });
            tried[target_idx] = true;
            let target = &self.upstream.targets[target_idx];
            let is_last = attempt + 1 == max_attempts;
            let mut forwarded = self.build_attempt(&mut prepared, target, is_last)?;
            let guard = self.pool.acquire(target_idx);
            let mut client = self.client.clone();

            tracing::debug!(
                method = %forwarded.method(),
                target = %forwarded.uri(),
                attempt = attempt + 1,
                "forwarding upstream"
            );

            match client.respond(&mut forwarded).await {
                Ok(response) => {
                    if self
                        .upstream
                        .passive_health
                        .is_some_and(|policy| policy.is_failure_status(response.status()))
                    {
                        self.pool
                            .record_failure(target_idx, self.upstream.passive_health);
                    } else {
                        self.pool.record_success(target_idx);
                    }
                    if !is_last
                        && prepared.can_retry
                        && self
                            .upstream
                            .retry_policy
                            .is_some_and(|policy| policy.retries_status(response.status()))
                    {
                        drop(guard);
                        continue;
                    }
                    return Ok(self.returned_response(response, accepts_trailers, Some(guard)));
                }
                Err(zenwave::Error::Timeout(_)) => {
                    self.pool
                        .record_failure(target_idx, self.upstream.passive_health);
                    drop(guard);
                    if !is_last
                        && prepared.can_retry
                        && self
                            .upstream
                            .retry_policy
                            .is_some_and(RetryPolicy::retries_timeout)
                    {
                        continue;
                    }
                    return Err(ProxyError::Timeout);
                }
                Err(error) => {
                    self.pool
                        .record_failure(target_idx, self.upstream.passive_health);
                    drop(guard);
                    if !is_last && prepared.can_retry {
                        continue;
                    }
                    return Err(ProxyError::Upstream(error));
                }
            }
        }
        unreachable!("max_attempts >= 1 always returns inside the loop")
    }
}

/// Why a request could not be proxied.
#[skyzen::error]
pub enum ProxyError {
    /// The upstream could not be reached, or broke off the exchange.
    #[error("the upstream failed: {0}", status = StatusCode::BAD_GATEWAY)]
    Upstream(#[from] zenwave::Error),
    /// The upstream did not answer in time.
    #[error("the upstream did not answer in time", status = StatusCode::GATEWAY_TIMEOUT)]
    Timeout,
    /// The request is a `CONNECT`, which asks for a tunnel to a host of the client's choosing; a
    /// reverse proxy forwards only to its upstream.
    #[error(
        "a reverse proxy opens no `CONNECT` tunnel",
        status = StatusCode::NOT_IMPLEMENTED
    )]
    Connect,
    /// The request's `Host` is not visible ASCII.
    #[error("the request's `Host` is not visible ASCII", status = StatusCode::BAD_REQUEST)]
    InvalidHost,
    /// Something before the proxy already took the request body.
    #[error(
        "the request body was taken before the proxy could forward it",
        status = StatusCode::INTERNAL_SERVER_ERROR
    )]
    BodyConsumed,
    /// The forwarded path does not form an upstream URI.
    #[error("the upstream target is not a URI: {0}", status = StatusCode::BAD_REQUEST)]
    Target(String),
    /// The upstream ended its response with trailer fields, and the client did not say it accepts
    /// them with `TE: trailers`.
    #[error(
        "the upstream sent trailers the client did not accept with `TE: trailers`",
        status = StatusCode::BAD_GATEWAY
    )]
    TrailersNotAccepted,
}

#[cfg(test)]
mod tests {
    use super::{Proxy, Upstream};
    use crate::runtime::ServingThread;

    /// A thread that runs no compio runtime has no driver to dial with, and building a proxy for
    /// it says so instead of guessing one.
    #[test]
    #[should_panic(expected = "Proxy::new needs a thread that runs compio")]
    fn a_proxy_for_a_thread_without_compio_is_refused() {
        let upstream = Upstream::new(&"http://127.0.0.1:9000".parse().unwrap()).unwrap();
        let _ = Proxy::new(&upstream, &ServingThread::without_compio());
    }
}
