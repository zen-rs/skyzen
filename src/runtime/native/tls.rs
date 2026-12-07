//! TLS on the per-core threads.
//!
//! `http-kit-tls` drives rustls straight over the compio stream: records are decrypted in place in
//! the buffer the socket read into and encrypted into the buffer it writes from, with no
//! `into_poll()` copy in front of the handshake. On Linux the record layer is then handed to the
//! kernel, so a file-region body leaves through `sendfile`/`splice` already encrypted.
//!
//! ALPN picks the protocol the decrypted stream speaks: `h2` goes directly to `skyzen-h2` and
//! anything else to `skyzen-h1`, both over the owned-buffer TLS stream without a copying poll
//! bridge. On Linux both HTTP/1.1 and HTTP/2 run over kernel TLS with `sendfile` and `splice`.
//!
//! Without the `server-tls` feature [`ServerTls`] has no values, which is what makes "TLS was
//! configured but this build cannot serve it" a refusal to start rather than a cleartext
//! listener.

#[cfg(feature = "server-tls")]
use std::cell::Cell;
use std::{future::Future, num::NonZeroUsize, rc::Rc};

use executor_core::compio::Runtime;
use http_kit_io::{
    compio::{Compio, TcpStream},
    Listener,
};
use skyzen_core::Endpoint;
use std::net::SocketAddr;

use super::{ListenAddr, RuntimeFailure, TlsFiles, TlsIdentity};

/// Why the server cannot terminate TLS.
#[derive(Debug)]
pub(super) enum TlsError {
    /// The binary was built without the `server-tls` feature.
    #[cfg(not(feature = "server-tls"))]
    FeatureMissing,
    /// TLS was requested for a listener that has no transport to encrypt.
    #[cfg(feature = "server-tls")]
    NotTcp,
    /// A certificate or key file could not be read.
    #[cfg(feature = "server-tls")]
    Io {
        /// The file that could not be read.
        path: std::path::PathBuf,
        /// What went wrong reading it.
        error: std::io::Error,
    },
    /// The certificate PEM held no certificates.
    #[cfg(feature = "server-tls")]
    NoCertificates {
        /// The file that was empty of them.
        path: std::path::PathBuf,
    },
    /// The key PEM held no private key.
    #[cfg(feature = "server-tls")]
    NoPrivateKey {
        /// The file that was empty of one.
        path: std::path::PathBuf,
    },
    /// The pair did not form a usable `rustls` configuration.
    #[cfg(feature = "server-tls")]
    Config(rustls::Error),
    /// The kernel's TLS offload could not be probed.
    #[cfg(all(feature = "server-tls", target_os = "linux"))]
    KernelProbe(std::io::Error),
}

impl std::fmt::Display for TlsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            #[cfg(not(feature = "server-tls"))]
            Self::FeatureMissing => write!(
                f,
                "TLS is configured, but this binary was built without skyzen's `server-tls` \
                 feature; add `features = [\"server-tls\"]` to the skyzen dependency"
            ),
            #[cfg(feature = "server-tls")]
            Self::NotTcp => write!(
                f,
                "TLS needs a TCP listener; a unix socket has no transport to encrypt \
                 (a fronting proxy terminates TLS for it instead)"
            ),
            #[cfg(feature = "server-tls")]
            Self::Io { path, error } => {
                write!(f, "could not read {}: {error}", path.display())
            }
            #[cfg(feature = "server-tls")]
            Self::NoCertificates { path } => {
                write!(f, "{} contains no PEM certificates", path.display())
            }
            #[cfg(feature = "server-tls")]
            Self::NoPrivateKey { path } => {
                write!(f, "{} contains no PEM private key", path.display())
            }
            #[cfg(feature = "server-tls")]
            Self::Config(error) => write!(f, "the TLS certificate/key pair is not usable: {error}"),
            #[cfg(all(feature = "server-tls", target_os = "linux"))]
            Self::KernelProbe(error) => {
                write!(f, "could not probe the kernel's TLS offload: {error}")
            }
        }
    }
}

impl std::error::Error for TlsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            #[cfg(feature = "server-tls")]
            Self::Io { error, .. } => Some(error),
            #[cfg(feature = "server-tls")]
            Self::Config(error) => Some(error),
            #[cfg(all(feature = "server-tls", target_os = "linux"))]
            Self::KernelProbe(error) => Some(error),
            _ => None,
        }
    }
}

/// The TLS acceptor shared by every connection of every thread.
#[cfg(feature = "server-tls")]
#[derive(Debug, Clone)]
pub(super) struct ServerTls {
    acceptor: http_kit_tls::TlsAcceptor,
    /// The PEM pair the acceptor was built from, read once, for the QUIC endpoint to present.
    #[cfg(feature = "http3")]
    identity: http_kit_h3::Identity,
}

#[cfg(feature = "http3")]
impl ServerTls {
    /// The certificate chain and key this acceptor presents, for HTTP/3 to present too.
    pub(super) fn identity(&self) -> http_kit_h3::Identity {
        self.identity.clone()
    }
}

/// Without `server-tls` the type is uninhabited, which is what makes the `None` the launch path
/// hands the threads a fact rather than a promise.
#[cfg(not(feature = "server-tls"))]
#[derive(Debug, Clone)]
pub(super) struct ServerTls(std::convert::Infallible);

/// How long a freshly accepted TLS connection may take to handshake, and an `h2` one to send its
/// preface, before it is dropped. Prevents idle clients from pinning per-connection tasks forever.
#[cfg(feature = "server-tls")]
const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Turn the configured [`TlsFiles`] into the acceptor every connection shares, or refuse the
/// start when they cannot become one.
///
/// A non-TCP listener is refused here: a filesystem socket has no transport to encrypt, so flags
/// that produced `files` for it can only have been set by mistake. This runs once, on the
/// starting thread, before any serving thread exists, which is where the kernel is probed.
#[cfg(feature = "server-tls")]
pub(super) fn build(
    files: Option<&TlsFiles>,
    addr: &ListenAddr,
) -> Result<Option<ServerTls>, RuntimeFailure> {
    let identity = files.cloned().map(TlsIdentity::Files);
    build_identity(identity.as_ref(), addr)
}

/// Turn a [`TlsIdentity`] (PEM file paths or in-memory PEM bytes) into the shared acceptor.
#[cfg(feature = "server-tls")]
pub(super) fn build_identity(
    identity: Option<&TlsIdentity>,
    addr: &ListenAddr,
) -> Result<Option<ServerTls>, RuntimeFailure> {
    match identity {
        None => Ok(None),
        Some(_) if !matches!(addr, ListenAddr::Tcp(_)) => {
            Err(RuntimeFailure::Tls(TlsError::NotTcp))
        }
        Some(TlsIdentity::Files(files)) => load_tls_acceptor(files)
            .map(Some)
            .map_err(RuntimeFailure::Tls),
        Some(TlsIdentity::Pem { cert_pem, key_pem }) => load_tls_pem(
            cert_pem.clone(),
            key_pem.clone(),
            std::path::Path::new("<in-memory cert PEM>"),
            std::path::Path::new("<in-memory key PEM>"),
        )
        .map(Some)
        .map_err(RuntimeFailure::Tls),
    }
}

/// Without `server-tls` a configured pair refuses the start and names the feature to add; the
/// alternative is cleartext under settings that promised TLS.
#[cfg(not(feature = "server-tls"))]
pub(super) const fn build(
    files: Option<&TlsFiles>,
    _addr: &ListenAddr,
) -> Result<Option<ServerTls>, RuntimeFailure> {
    match files {
        None => Ok(None),
        Some(_) => Err(RuntimeFailure::Tls(TlsError::FeatureMissing)),
    }
}

/// Without `server-tls`, any [`TlsIdentity`] refuses the start cleanly.
#[cfg(not(feature = "server-tls"))]
pub(super) const fn build_identity(
    identity: Option<&TlsIdentity>,
    _addr: &ListenAddr,
) -> Result<Option<ServerTls>, RuntimeFailure> {
    match identity {
        None => Ok(None),
        Some(_) => Err(RuntimeFailure::Tls(TlsError::FeatureMissing)),
    }
}

/// What reading the PEM file at `path` failed with.
#[cfg(feature = "server-tls")]
fn pem_error(path: &std::path::Path, error: rustls::pki_types::pem::Error) -> TlsError {
    use rustls::pki_types::pem::Error;

    let error = match error {
        Error::Io(error) => error,
        other => std::io::Error::new(std::io::ErrorKind::InvalidData, other),
    };
    TlsError::Io {
        path: path.to_owned(),
        error,
    }
}

/// Load `files` and build the shared acceptor, advertising `h2` and `http/1.1` on ALPN so real
/// HTTPS clients can negotiate HTTP/2. On Linux the acceptor hands each connection's records to
/// the kernel once its handshake completes, where the kernel takes the negotiated suite.
///
/// The aws-lc-rs provider is the one the workspace already converged on — the AWS SDK's
/// `default-https-client` uses it — and it is handed to the builder explicitly rather than
/// installed as a process default.
#[cfg(feature = "server-tls")]
fn load_tls_acceptor(files: &TlsFiles) -> Result<ServerTls, TlsError> {
    // Each file is read exactly once: rustls parses these bytes, and with HTTP/3 the same bytes
    // are what QUIC's TLS presents, so the two listeners cannot end up with different identities.
    let read = |path: &std::path::Path| {
        std::fs::read(path).map_err(|error| TlsError::Io {
            path: path.to_owned(),
            error,
        })
    };
    let cert_pem = read(&files.cert)?;
    let key_pem = read(&files.key)?;
    load_tls_pem(cert_pem, key_pem, &files.cert, &files.key)
}

#[cfg(feature = "server-tls")]
fn load_tls_pem(
    cert_pem: Vec<u8>,
    key_pem: Vec<u8>,
    cert_label: &std::path::Path,
    key_label: &std::path::Path,
) -> Result<ServerTls, TlsError> {
    use rustls::pki_types::{pem::PemObject as _, CertificateDer, PrivateKeyDer};

    let certs = CertificateDer::pem_slice_iter(&cert_pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| pem_error(cert_label, error))?;
    if certs.is_empty() {
        return Err(TlsError::NoCertificates {
            path: cert_label.to_owned(),
        });
    }

    let key = match PrivateKeyDer::from_pem_slice(&key_pem) {
        Ok(key) => key,
        Err(rustls::pki_types::pem::Error::NoItemsFound) => {
            return Err(TlsError::NoPrivateKey {
                path: key_label.to_owned(),
            })
        }
        Err(error) => return Err(pem_error(key_label, error)),
    };

    let mut config = rustls::ServerConfig::builder_with_provider(
        rustls::crypto::aws_lc_rs::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .map_err(TlsError::Config)?
    .with_no_client_auth()
    .with_single_cert(certs, key)
    .map_err(TlsError::Config)?;
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let acceptor = http_kit_tls::TlsAcceptor::new(std::sync::Arc::new(config));
    #[cfg(target_os = "linux")]
    let acceptor =
        acceptor.with_kernel_tls(http_kit_tls::KernelTls::probe().map_err(TlsError::KernelProbe)?);
    Ok(ServerTls {
        acceptor,
        #[cfg(feature = "http3")]
        identity: http_kit_h3::Identity::from_pem(cert_pem, key_pem),
    })
}

/// What serves the decrypted connections.
#[derive(Debug, Clone)]
#[cfg_attr(
    not(feature = "server-tls"),
    expect(
        dead_code,
        reason = "only a TLS build reads what serves the connections"
    )
)]
pub(super) struct Protocols {
    /// The serving thread's driver, whose timer bounds the handshake and serves the connection.
    pub(super) io: Compio,
    /// `skyzen-h1`'s server, carrying `Alt-Svc` when HTTP/3 is active.
    pub(super) h1: skyzen_h1::H1,
    /// `skyzen-h2`'s server, carrying `Alt-Svc` when HTTP/3 is active.
    pub(super) h2: skyzen_h2::H2,
}

/// Serve TLS connections from `listener` until `shutdown`, then wait for the open ones.
///
/// Nothing is shared with the other threads but the acceptor: the handshake, the protocol choice
/// and the connection all run on the thread that accepted it, on a task of its own, so a client
/// that stalls its handshake holds up nobody else's accept.
#[cfg(feature = "server-tls")]
pub(super) async fn serve<L, E>(
    executor: Rc<Runtime>,
    listener: L,
    endpoint: E,
    shutdown: impl Future<Output = ()> + 'static,
    tls: ServerTls,
    max_connections: NonZeroUsize,
    protocols: Protocols,
) where
    L: Listener<Stream = TcpStream, Addr = SocketAddr>,
    E: Endpoint + Clone + 'static,
{
    use core::{convert::Infallible, pin::pin};

    use executor_core::{LocalExecutor as _, Task as _};
    use futures_util::future::{select, Either};
    use tracing::{debug, debug_span, error, warn, Instrument as _};

    // Nothing is ever sent on either channel. Dropping `stop` closes it, which every connection
    // watches to begin its graceful shutdown; each connection holds a clone of `live`, so
    // `drained` resolves once the last one has closed.
    let (stop, stopping) = async_channel::bounded::<Infallible>(1);
    let (live, drained) = async_channel::bounded::<Infallible>(1);
    let open = Rc::new(Cell::new(0_usize));

    let mut shutdown = pin!(shutdown);
    loop {
        let accept = pin!(listener.accept());
        let (stream, peer) = match select(accept, shutdown.as_mut()).await {
            Either::Left((Ok(accepted), _)) => accepted,
            Either::Left((Err(error), _)) => {
                error!("accept failed: {error}");
                continue;
            }
            Either::Right(((), _)) => break,
        };
        if open.get() >= max_connections.get() {
            warn!("connection limit reached; closing a connection");
            continue;
        }
        debug!("accepted connection from {peer}");

        open.set(open.get() + 1);
        let slot = Slot(Rc::clone(&open));
        let live = live.clone();
        let stopping = stopping.clone();
        let tls = tls.clone();
        let endpoint = endpoint.clone();
        let Protocols { io, h1, h2 } = protocols.clone();
        let connection_executor = Rc::clone(&executor);
        executor
            .spawn_local(
                async move {
                    let _slot = slot;
                    let Some(accepted) =
                        negotiate(stream, &tls, &io, HANDSHAKE_TIMEOUT, HANDSHAKE_TIMEOUT).await
                    else {
                        return;
                    };
                    let stop = async move {
                        // Resolves with an error once `stop` is dropped.
                        let _ = stopping.recv().await;
                    };
                    match accepted {
                        Accepted::Http1(stream) => {
                            h1.serve_connection(io, stream, Some(peer), endpoint, stop, live)
                                .await;
                        }
                        Accepted::Http2(stream, read_buf) => {
                            h2.serve_connection_with_read_buf(
                                io,
                                connection_executor,
                                stream,
                                read_buf,
                                Some(peer),
                                endpoint,
                                stop,
                                live,
                            )
                            .await;
                        }
                    }
                }
                .instrument(debug_span!("tls_connection", %peer)),
            )
            .detach();
    }

    drop(stop);
    drop(live);
    let _ = drained.recv().await;
}

/// Without `server-tls` there is no [`ServerTls`] to hold, so this cannot be called.
#[cfg(not(feature = "server-tls"))]
#[expect(
    clippy::unused_async,
    reason = "the call exists without the feature too, where no value reaches it"
)]
pub(super) async fn serve<L, E>(
    _executor: Rc<Runtime>,
    _listener: L,
    _endpoint: E,
    _shutdown: impl Future<Output = ()> + 'static,
    tls: ServerTls,
    _max_connections: NonZeroUsize,
    _protocols: Protocols,
) where
    L: Listener<Stream = TcpStream, Addr = SocketAddr>,
    E: Endpoint + Clone + 'static,
{
    match tls.0 {}
}

/// Counts a connection against the limit for as long as it lives.
#[cfg(feature = "server-tls")]
struct Slot(Rc<Cell<usize>>);

#[cfg(feature = "server-tls")]
impl Drop for Slot {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

/// A connection that has finished its TLS handshake, by the protocol ALPN chose for it.
#[cfg(feature = "server-tls")]
enum Accepted<S: http_kit_tls::Transport> {
    /// HTTP/1.1, on the TLS stream itself.
    Http1(http_kit_tls::TlsStream<S, http_kit_tls::Server>),
    /// HTTP/2, on the TLS stream itself, with the validated 24-byte connection preface.
    Http2(
        http_kit_tls::TlsStream<S, http_kit_tls::Server>,
        bytes::BytesMut,
    ),
}

/// Run the TLS handshake under `handshake` and work out which HTTP version the connection speaks,
/// waiting at most `preface` for an `h2` client's preface.
///
/// The connection's TLS mode, version, suite and ALPN outcome are recorded as a debug event in
/// the connection's span.
///
/// `None` means the connection is already dead — a failed handshake or an `h2` client that never
/// sent its preface — having been logged here rather than by the caller.
///
/// The handshake runs boxed: with kernel TLS state on Linux its future is about 17 KiB, more than
/// a connection task should carry inline for the connection's whole life.
#[cfg(feature = "server-tls")]
async fn negotiate<S>(
    stream: S,
    tls: &ServerTls,
    timer: &Compio,
    handshake: std::time::Duration,
    preface: std::time::Duration,
) -> Option<Accepted<S>>
where
    S: http_kit_tls::Transport,
{
    Box::pin(handshake_and_sniff(stream, tls, timer, handshake, preface)).await
}

/// [`negotiate`]'s body, unboxed.
#[cfg(feature = "server-tls")]
async fn handshake_and_sniff<S>(
    stream: S,
    tls: &ServerTls,
    timer: &Compio,
    handshake: std::time::Duration,
    preface: std::time::Duration,
) -> Option<Accepted<S>>
where
    S: http_kit_tls::Transport,
{
    use core::pin::pin;

    use bytes::BytesMut;
    use futures_util::future::{select, Either};
    use http_kit_io::{BufResult, Read as _, Timer as _};
    use skyzen_h2::CLIENT_PREFACE;
    use tracing::debug;

    let acceptor = tls.acceptor.clone().with_handshake_timeout(Some(handshake));
    let mut stream = match acceptor.accept(stream, timer).await {
        Ok(stream) => stream,
        Err(http_kit_tls::HandshakeError::TimedOut(_)) => {
            debug!("timed out in TLS handshake");
            return None;
        }
        Err(error) => {
            // TCP probes that connect and close, and plaintext clients knocking on an HTTPS
            // port, are routine noise on a public listener — debug, not error.
            debug!("TLS handshake failed: {error}");
            return None;
        }
    };

    let negotiated = stream.negotiated();
    debug!(
        mode = ?negotiated.mode(),
        version = ?negotiated.protocol_version(),
        suite = ?negotiated.cipher_suite().suite(),
        alpn = ?negotiated.alpn_protocol().map(String::from_utf8_lossy),
        "TLS handshake complete"
    );

    // RFC 9113 §3.3: over TLS the protocol comes from ALPN alone — an `h2` promise still owes the
    // real preface inside the bound (without it an idle client pins the connection task forever),
    // and any other negotiated outcome is served HTTP/1.1 whatever bytes the client sends. There
    // is no h2c-by-sniffing on a TLS connection.
    match stream.alpn_protocol() {
        Some(b"h2") => {
            let mut buf = BytesMut::with_capacity(CLIENT_PREFACE.len());
            let mut deadline = pin!(timer.sleep(preface));
            while buf.len() < CLIENT_PREFACE.len() {
                let wanted = CLIENT_PREFACE.len() - buf.len();
                let scratch = Vec::with_capacity(wanted);
                let next = pin!(stream.read(scratch));
                match select(next, deadline.as_mut()).await {
                    Either::Left((BufResult(Ok(0), _), _)) => {
                        debug!("ALPN negotiated h2 but the connection closed inside the preface");
                        return None;
                    }
                    Either::Left((BufResult(Ok(_), filled), _)) => {
                        buf.extend_from_slice(&filled);
                    }
                    Either::Left((BufResult(Err(error), _), _)) => {
                        debug!("failed to read the connection preface: {error}");
                        return None;
                    }
                    Either::Right(((), _)) => {
                        debug!("timed out waiting for the HTTP/2 connection preface");
                        return None;
                    }
                }
                if CLIENT_PREFACE[..buf.len()] != buf[..] {
                    debug!("ALPN negotiated h2 but the connection does not open with the preface");
                    return None;
                }
            }
            Some(Accepted::Http2(stream, buf))
        }
        _ => Some(Accepted::Http1(stream)),
    }
}

#[cfg(all(test, feature = "server-tls"))]
mod tests {
    use core::convert::Infallible;
    use std::{rc::Rc, sync::Arc};

    use executor_core::compio::Runtime;
    use http_kit::{Body, Response};
    use http_kit_io::{
        compio::{Compio, TcpStream},
        BufResult, Dial as _, Listen as _, Listener as _, Read as _,
    };
    use http_kit_tls::{rustls, TlsConnector};
    use skyzen_h1::H1;
    use skyzen_h2::{CLIENT_PREFACE, H2};

    use super::{
        load_tls_acceptor, negotiate, serve, Accepted, Protocols, ServerTls, TlsError,
        HANDSHAKE_TIMEOUT,
    };
    use crate::{runtime::native::TlsFiles, Endpoint};

    /// The preface wait of the test whose client completes its handshake and then goes silent.
    /// Only that wait is shortened: every handshake in these tests runs under the production
    /// [`HANDSHAKE_TIMEOUT`], so no test depends on how fast a loaded debug build handshakes.
    const SHORT_PREFACE: core::time::Duration = core::time::Duration::from_millis(250);

    /// Chinese, Japanese and Korean, so a body that is not ASCII crosses the records intact.
    const CJK: &str = "你好，世界。こんにちは、世界。안녕하세요, 세계.";

    /// A self-signed leaf + key as PEM files in a fresh temporary directory.
    /// The leaf's DER bytes come back too, so the client side can pin it as its root.
    fn tls_material() -> (tempfile::TempDir, TlsFiles, Vec<u8>) {
        let certified =
            rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).expect("rcgen");
        let dir = tempfile::tempdir().expect("tempdir");
        let cert = dir.path().join("cert.pem");
        let key = dir.path().join("key.pem");
        std::fs::write(&cert, certified.cert.pem()).expect("write cert");
        std::fs::write(&key, certified.signing_key.serialize_pem()).expect("write key");
        (
            dir,
            TlsFiles { cert, key },
            certified.cert.der().as_ref().to_vec(),
        )
    }

    /// A TLS client verifying against the generated chain and offering one ALPN
    /// protocol — the same real handshake rustls runs for any HTTPS client.
    fn tls_connector(der: &[u8], alpn: &[u8]) -> TlsConnector {
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(rustls::pki_types::CertificateDer::from(der.to_vec()))
            .expect("the generated cert is a valid root");
        let mut config = rustls::ClientConfig::builder_with_provider(
            rustls::crypto::aws_lc_rs::default_provider().into(),
        )
        .with_safe_default_protocol_versions()
        .expect("default protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
        config.alpn_protocols = vec![alpn.to_vec()];
        TlsConnector::new(Arc::new(config))
    }

    fn server_name() -> rustls::pki_types::ServerName<'static> {
        rustls::pki_types::ServerName::try_from("localhost").expect("localhost is a DNS name")
    }

    fn acceptor() -> (tempfile::TempDir, ServerTls, Vec<u8>) {
        let (dir, files, der) = tls_material();
        let tls = load_tls_acceptor(&files).expect("the generated pair loads");
        (dir, tls, der)
    }

    /// Run `test` on a compio runtime, handing it the runtime to spawn servers on.
    fn on_compio<F: std::future::Future>(test: impl FnOnce(Rc<Runtime>) -> F) -> F::Output {
        let runtime = Rc::new(Runtime::new().expect("compio runtime"));
        let future = test(Rc::clone(&runtime));
        runtime.block_on(future)
    }

    /// Connect to `addr` and complete a TLS handshake offering `alpn`.
    async fn tls_client(
        addr: std::net::SocketAddr,
        der: &[u8],
        alpn: &[u8],
    ) -> http_kit_tls::TlsStream<TcpStream, http_kit_tls::Client> {
        let io = Compio::default();
        let stream = io.connect(addr).await.expect("connect");
        tls_connector(der, alpn)
            .connect(server_name(), stream, &io)
            .await
            .expect("client handshake")
    }

    async fn write_all(stream: &mut (impl http_kit_io::Write + ?Sized), bytes: Vec<u8>) {
        let BufResult(written, _) = stream.write_all(bytes).await;
        written.expect("write");
    }

    /// Read until `stream` has produced at least `wanted` bytes or ends.
    async fn read_at_least(stream: &mut impl http_kit_io::Read, wanted: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buf = Vec::with_capacity(16 * 1024);
        while out.len() < wanted {
            let BufResult(read, filled) = stream.read(buf).await;
            if read.expect("read") == 0 {
                break;
            }
            out.extend_from_slice(&filled);
            buf = filled;
        }
        out
    }

    /// Send a `GET` over `stream` and read the response, its head and its `Content-Length` body.
    async fn get(stream: &mut (impl http_kit_io::Read + http_kit_io::Write)) -> (String, Vec<u8>) {
        write_all(
            stream,
            b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n".to_vec(),
        )
        .await;
        let mut response = Vec::new();
        let (head_len, length) = loop {
            let more = read_at_least(stream, 1).await;
            assert!(!more.is_empty(), "the response ended inside its head");
            response.extend_from_slice(&more);
            if let Some(end) = response.windows(4).position(|window| window == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&response[..end]).to_lowercase();
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .map(|value| value.trim().parse::<usize>().expect("a numeric length"))
                    .expect("the response has a content-length");
                break (end + 4, length);
            }
        };
        while response.len() < head_len + length {
            let more = read_at_least(stream, 1).await;
            assert!(!more.is_empty(), "the response ended inside its body");
            response.extend_from_slice(&more);
        }
        let head = String::from_utf8_lossy(&response[..head_len]).into_owned();
        (head, response[head_len..head_len + length].to_vec())
    }

    #[test]
    fn tls_acceptor_loads_a_real_pem_pair() {
        let (_dir, files, _der) = tls_material();
        load_tls_acceptor(&files).expect("a generated pair builds an acceptor");
    }

    #[test]
    fn tls_acceptor_names_the_file_it_cannot_read() {
        let files = TlsFiles {
            cert: "/no/such/cert.pem".into(),
            key: "/no/such/key.pem".into(),
        };
        match load_tls_acceptor(&files) {
            Err(TlsError::Io { path, .. }) => {
                assert_eq!(path, std::path::Path::new("/no/such/cert.pem"));
            }
            _ => panic!("expected an Io error naming the cert path"),
        }
    }

    #[test]
    fn tls_acceptor_rejects_a_pem_without_certificates() {
        let (_dir, files, _der) = tls_material();
        std::fs::write(&files.cert, "definitely not a PEM file\n").expect("write");
        match load_tls_acceptor(&files) {
            Err(TlsError::NoCertificates { path }) => {
                assert_eq!(path, files.cert);
            }
            _ => panic!("expected NoCertificates"),
        }
    }

    #[test]
    fn tls_acceptor_rejects_a_pem_without_a_key() {
        let (_dir, files, _der) = tls_material();
        std::fs::write(&files.key, "definitely not a PEM file\n").expect("write");
        match load_tls_acceptor(&files) {
            Err(TlsError::NoPrivateKey { path }) => {
                assert_eq!(path, files.key);
            }
            _ => panic!("expected NoPrivateKey"),
        }
    }

    #[test]
    #[cfg(unix)]
    fn tls_on_a_unix_listener_is_refused() {
        let files = TlsFiles {
            cert: "cert.pem".into(),
            key: "key.pem".into(),
        };
        let addr = crate::runtime::native::ListenAddr::Unix("/tmp/skyzen-tls-test.sock".into());
        match super::build(Some(&files), &addr) {
            Err(crate::runtime::native::RuntimeFailure::Tls(TlsError::NotTcp)) => {}
            other => panic!("expected the unix listener to refuse TLS, got {other:?}"),
        }
    }

    /// The endpoint the TLS tests serve through the real `IntoService` machinery.
    #[derive(Clone)]
    struct TlsEndpoint;

    impl Endpoint for TlsEndpoint {
        type Error = Infallible;

        fn respond(
            &mut self,
            _request: &mut crate::Request,
        ) -> impl std::future::Future<Output = Result<crate::Response, Self::Error>> {
            std::future::ready(Ok(Response::new(Body::from_bytes(CJK))))
        }
    }

    /// Start the whole per-thread pipeline on `runtime`, serving `endpoint`, and return the
    /// address plus the handle that stops it.
    fn start<E: Endpoint + Clone + 'static>(
        runtime: &Rc<Runtime>,
        tls: ServerTls,
        endpoint: E,
    ) -> (
        std::net::SocketAddr,
        async_channel::Sender<Infallible>,
        impl std::future::Future<Output = ()>,
    ) {
        let listener = Compio::default()
            .bind_tcp("127.0.0.1:0".parse().unwrap())
            .expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let (stop, stopping) = async_channel::bounded::<Infallible>(1);
        let task = executor_core::LocalExecutor::spawn_local(
            &**runtime,
            serve(
                Rc::clone(runtime),
                listener,
                endpoint,
                async move {
                    let _ = stopping.recv().await;
                },
                tls,
                8.try_into().unwrap(),
                Protocols {
                    io: Compio::default(),
                    h1: H1::default(),
                    h2: H2::default(),
                },
            ),
        );
        (addr, stop, task)
    }

    /// A real loopback handshake through the whole per-thread pipeline: ALPN `http/1.1` gets an
    /// actual response over the decrypted stream, with a body of Chinese, Japanese and Korean text.
    #[test]
    fn https_http1_is_served() {
        let (_dir, tls, der) = acceptor();
        on_compio(|runtime| async move {
            let (addr, stop, task) = start(&runtime, tls, TlsEndpoint);

            let mut client = tls_client(addr, &der, b"http/1.1").await;
            assert_eq!(client.alpn_protocol(), Some(b"http/1.1".as_slice()));
            let (head, body) = get(&mut client).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            assert_eq!(String::from_utf8(body).expect("UTF-8 body"), CJK);

            drop(stop);
            task.await;
        });
    }

    /// ALPN `h2` goes straight to `skyzen-h2` over the owned-buffer TLS stream: a full HTTP/2
    /// request returns the CJK response body intact without any copying poll adapter.
    #[test]
    fn https_h2_is_negotiated_and_served() {
        use futures_lite::future::zip;
        use http_kit::{Request, StatusCode};
        use http_kit_h2::{handshake_stream, ClientConfig};

        let (_dir, tls, der) = acceptor();
        on_compio(|runtime| async move {
            let (addr, stop, task) = start(&runtime, tls, TlsEndpoint);

            let client = tls_client(addr, &der, b"h2").await;
            assert_eq!(client.alpn_protocol(), Some(b"h2".as_slice()));
            let (send, conn) = handshake_stream(client, Compio::default(), ClientConfig::default());
            let mut req = Request::new(Body::empty());
            *req.uri_mut() = "https://localhost/".parse().unwrap();
            let (ran, body) = zip(conn.run(), async move {
                let resp = send.send(req).await.expect("h2 response");
                assert_eq!(resp.status(), StatusCode::OK);
                let bytes = resp.into_body().into_bytes().await.expect("h2 body");
                drop(send);
                bytes
            })
            .await;
            ran.expect("h2 client connection");
            assert_eq!(std::str::from_utf8(&body).expect("UTF-8 body"), CJK);

            drop(stop);
            task.await;
        });
    }

    /// An `h2` client still owes the connection its preface inside the same bound a cleartext
    /// one gets: complete the handshake, then send nothing — the server must drop the
    /// connection rather than wait forever.
    #[test]
    fn an_h2_client_that_never_sends_a_preface_is_dropped() {
        let (_dir, tls, der) = acceptor();
        on_compio(|_| async move {
            let listener = Compio::default()
                .bind_tcp("127.0.0.1:0".parse().unwrap())
                .expect("bind loopback");
            let addr = listener.local_addr().expect("local addr");

            let serve = async {
                let (stream, _peer) = listener.accept().await.expect("accept");
                negotiate(
                    stream,
                    &tls,
                    &Compio::default(),
                    HANDSHAKE_TIMEOUT,
                    SHORT_PREFACE,
                )
                .await
                .is_none()
            };
            let client = async {
                let mut tls = tls_client(addr, &der, b"h2").await;
                // Handshake done — now go silent. The server's deadline closes this.
                let BufResult(read, _) = tls.read(vec![0_u8; 8]).await;
                read
            };
            // Boxed: on Linux the stream carries kernel TLS state, which makes the join large.
            let (dropped, read) = Box::pin(futures_util::future::join(serve, client)).await;
            assert!(
                dropped,
                "a silent h2 connection must be dropped, not served"
            );
            assert!(
                matches!(read, Ok(0) | Err(_)),
                "the client must observe the close, got {read:?}"
            );
        });
    }

    /// RFC 9113 §3.3: over TLS the protocol is ALPN's, not the bytes'. An `http/1.1` client that
    /// sends the HTTP/2 preface anyway must still be served HTTP/1 — cleartext keeps its sniff,
    /// TLS does not get one.
    #[test]
    fn an_h1_alpn_client_sending_the_h2_preface_stays_h1() {
        let (_dir, tls, der) = acceptor();
        on_compio(|_| async move {
            let listener = Compio::default()
                .bind_tcp("127.0.0.1:0".parse().unwrap())
                .expect("bind loopback");
            let addr = listener.local_addr().expect("local addr");

            let serve = async {
                let (stream, _peer) = listener.accept().await.expect("accept");
                negotiate(
                    stream,
                    &tls,
                    &Compio::default(),
                    HANDSHAKE_TIMEOUT,
                    HANDSHAKE_TIMEOUT,
                )
                .await
            };
            let request = async {
                let mut tls = tls_client(addr, &der, b"http/1.1").await;
                write_all(&mut tls, CLIENT_PREFACE.to_vec()).await;
                tls
            };
            // Boxed: on Linux the stream carries kernel TLS state, which makes the join large.
            let (accepted, _tls) = Box::pin(futures_util::future::join(serve, request)).await;
            assert!(
                matches!(accepted, Some(Accepted::Http1(_))),
                "an http/1.1 ALPN must never serve h2"
            );
        });
    }

    /// A TCP probe that connects and closes, and a plaintext client on the HTTPS port, are
    /// refused at the handshake without taking anything else down.
    #[test]
    fn a_failed_handshake_ends_the_connection_quietly() {
        let (_dir, tls, _der) = acceptor();
        on_compio(|_| async move {
            let listener = Compio::default()
                .bind_tcp("127.0.0.1:0".parse().unwrap())
                .expect("bind loopback");
            let addr = listener.local_addr().expect("local addr");

            let serve = async {
                let (stream, _peer) = listener.accept().await.expect("accept");
                negotiate(
                    stream,
                    &tls,
                    &Compio::default(),
                    HANDSHAKE_TIMEOUT,
                    HANDSHAKE_TIMEOUT,
                )
                .await
                .is_none()
            };
            let client = async {
                let mut stream = Compio::default().connect(addr).await.expect("connect");
                write_all(&mut stream, b"GET / HTTP/1.1\r\nHost: x\r\n\r\n".to_vec()).await;
                stream
            };
            // Boxed: on Linux the stream carries kernel TLS state, which makes the join large.
            let (refused, _stream) = Box::pin(futures_util::future::join(serve, client)).await;
            assert!(refused, "a plaintext client must not complete a handshake");
        });
    }

    /// Every event the test thread records, as text.
    #[cfg(target_os = "linux")]
    #[derive(Clone, Default)]
    struct Captured(Arc<std::sync::Mutex<Vec<u8>>>);

    #[cfg(target_os = "linux")]
    impl Captured {
        /// A subscriber writing every event at `level` and above here.
        fn subscriber(&self, level: tracing::Level) -> impl tracing::Subscriber + Send + Sync {
            tracing_subscriber::fmt()
                .with_max_level(level)
                .with_ansi(false)
                .with_writer(self.clone())
                .finish()
        }

        fn text(&self) -> String {
            String::from_utf8(self.0.lock().expect("log lock").clone()).expect("UTF-8 log")
        }
    }

    #[cfg(target_os = "linux")]
    impl std::io::Write for Captured {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("log lock").extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[cfg(target_os = "linux")]
    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
        type Writer = Self;

        fn make_writer(&'a self) -> Self {
            self.clone()
        }
    }

    /// On Linux every accepted connection moves to kernel TLS, and a file region goes out through
    /// it intact. The mode is read from the handshake event the runtime records in the
    /// connection's span.
    #[test]
    #[cfg(target_os = "linux")]
    fn linux_connections_use_kernel_tls_and_serve_file_regions() {
        /// Answers every request with the whole of a file, as a file-region body.
        #[derive(Clone)]
        struct FileEndpoint(std::path::PathBuf, u64);

        impl Endpoint for FileEndpoint {
            type Error = Infallible;

            fn respond(
                &mut self,
                _request: &mut crate::Request,
            ) -> impl std::future::Future<Output = Result<crate::Response, Self::Error>>
            {
                let file = std::fs::File::open(&self.0).expect("open the file to serve");
                std::future::ready(Ok(Response::new(Body::from_file_region(
                    http_kit::FileRegion::new(file, 0, self.1),
                ))))
            }
        }

        let payload: Vec<u8> = (0..20_000)
            .flat_map(|line| format!("{line:06} {CJK}\n").into_bytes())
            .collect();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("payload.txt");
        std::fs::write(&path, &payload).expect("write the payload");

        let log = Captured::default();
        let (_dir, tls, der) = acceptor();
        tracing::subscriber::with_default(log.subscriber(tracing::Level::DEBUG), || {
            on_compio(|runtime| async move {
                let endpoint = FileEndpoint(path, payload.len() as u64);
                let (addr, stop, task) = start(&runtime, tls, endpoint);

                let mut client = tls_client(addr, &der, b"http/1.1").await;
                let (head, body) = get(&mut client).await;
                assert!(head.starts_with("HTTP/1.1 200"), "{head}");
                assert!(body == payload, "the file region arrived changed over h1");

                let h2_client = tls_client(addr, &der, b"h2").await;
                let (send, conn) = http_kit_h2::handshake_stream(
                    h2_client,
                    Compio::default(),
                    http_kit_h2::ClientConfig::default(),
                );
                let mut req = crate::Request::new(Body::empty());
                *req.uri_mut() = "https://localhost/".parse().unwrap();
                let (ran, h2_body) = futures_lite::future::zip(conn.run(), async move {
                    let resp = send.send(req).await.expect("h2 kTLS response");
                    let bytes = resp.into_body().into_bytes().await.expect("h2 kTLS body");
                    drop(send);
                    bytes
                })
                .await;
                ran.expect("h2 kTLS connection");
                assert!(
                    &h2_body[..] == payload.as_slice(),
                    "the file region arrived changed over h2"
                );

                drop(stop);
                task.await;
            });
        });

        let log = log.text();
        assert!(
            log.contains("TLS handshake complete") && log.contains("mode=Kernel"),
            "the connection did not move to kernel TLS:\n{log}"
        );
    }

    /// `StaticDir` over kernel TLS: a file above the inline limit reaches the socket through
    /// `SendFile` — `http-kit-h1` records `sending a file region` exactly where it calls it — on a
    /// connection the kernel encrypts, so the file's bytes never enter user space.
    #[test]
    #[cfg(target_os = "linux")]
    fn static_files_go_through_send_file_over_kernel_tls() {
        use crate::{
            routing::{build, Route},
            static_files::{StaticCacheSettings, StaticDir},
        };

        let payload: Vec<u8> = (0..20_000)
            .flat_map(|line| format!("{line:06} {CJK}\n").into_bytes())
            .collect();
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("index.html"), &payload).expect("write the payload");

        let log = Captured::default();
        let (_tls_dir, tls, der) = acceptor();
        tracing::subscriber::with_default(log.subscriber(tracing::Level::TRACE), || {
            on_compio(|runtime| async move {
                let thread = crate::runtime::ServingThread::on_ring(
                    Compio::default()
                        .register_fixed_region()
                        .await
                        .expect("a ring asked for no region registers none"),
                );
                // Inline limit zero: the file is cached as an open descriptor, sent as a region.
                let router =
                    build(Route::new((StaticDir::new("/", dir.path(), &thread)
                        .cache(StaticCacheSettings::new(16, 0)),)))
                    .expect("the router builds");
                let (addr, stop, task) = start(&runtime, tls, router);

                let mut client = tls_client(addr, &der, b"http/1.1").await;
                let (head, body) = get(&mut client).await;
                assert!(head.starts_with("HTTP/1.1 200"), "{head}");
                assert!(body == payload, "the file arrived changed");

                drop(stop);
                task.await;
            });
        });

        let log = log.text();
        assert!(
            log.contains("TLS handshake complete") && log.contains("mode=Kernel"),
            "the connection did not move to kernel TLS:\n{log}"
        );
        assert!(
            log.contains("sending a file region"),
            "the file did not go through send_file:\n{log}"
        );
    }
}

#[cfg(all(test, not(feature = "server-tls")))]
mod tests {
    use super::{TlsError, TlsFiles};
    use crate::runtime::native::{ListenAddr, RuntimeFailure};

    /// Without `server-tls` a configured pair is refused at startup and names the feature — it
    /// must never degrade to cleartext.
    #[test]
    fn tls_config_without_the_feature_is_refused() {
        let files = TlsFiles {
            cert: "cert.pem".into(),
            key: "key.pem".into(),
        };
        let addr = ListenAddr::Tcp("127.0.0.1:0".parse().unwrap());
        match super::build(Some(&files), &addr) {
            Err(RuntimeFailure::Tls(TlsError::FeatureMissing)) => {}
            other => panic!("expected the missing feature to be refused, got {other:?}"),
        }
    }
}
