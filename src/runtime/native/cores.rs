//! Thread-per-core serving.
//!
//! One thread per core, each running a compio runtime of its own. Every thread has its own
//! listener on the same address, builds its own router from the application's
//! [`EndpointFactory`], and serves the connections it accepts to completion without ever handing
//! one to another thread: nothing a request touches is shared except the services the factory
//! captured, which are `Send + Sync`.
//!
//! On Linux and Android each thread binds the address itself with `SO_REUSEPORT` and the kernel
//! spreads incoming connections over the listeners. Elsewhere that option does not balance (macOS
//! and the BSDs hand every connection to one listener; Windows has no equivalent), so the threads
//! share one socket through duplicated descriptors and whichever is idle takes the next
//! connection: the same program, balanced by the accept queue instead of by the kernel's hash.
//!
//! Windows cannot share a socket that way, since a completion port takes a socket only once: one
//! thread accepts and deals the connections out to the serving threads (see [`super::handoff`]).

use core::{convert::Infallible, future::Future, pin::pin};
use std::{cell::Cell, io, num::NonZeroUsize, rc::Rc, sync::Arc, thread, time::Duration};

use async_channel::{bounded, Receiver, Sender};
use bytes::BytesMut;
use executor_core::{compio::Runtime, AnyExecutor, LocalExecutor as _, Task as _};
use futures_util::future::{select, Either};
#[cfg(not(windows))]
use http_kit_io::FromStd as _;
#[cfg(unix)]
use http_kit_io::FromStdUnix as _;
use http_kit_io::{
    compio::{Compio, Ring, TcpStream},
    BufResult, Listener, Read, ReadOwned, Received, SendFile, SpliceRead, SpliceWrite, Split,
    TcpOptions, Timer as _, Write,
};
use skyzen_core::{AltSvc, EndpointFactory, PeerAddress};
use skyzen_h1::H1;
use skyzen_h2::{CLIENT_PREFACE, H2};
use tracing::{debug, error, warn};

use super::{
    busy_poll::BusyPoll,
    handoff::{Acceptor, Incoming},
    http3::Http3,
    mptcp::Mptcp,
    steering::Pins,
    tls::{Protocols, ServerTls},
    HttpServer, IoSettings, RuntimeFailure,
};
use crate::{
    runtime::{context::ShutdownGuard, ServingThread, WorkerContext},
    Endpoint, Request, Response,
};

/// A bound, listening socket waiting for the thread that will serve it.
#[derive(Debug)]
pub(super) enum Socket {
    /// A TCP listener of this thread's own. Windows never has one: its threads are dealt their
    /// connections.
    #[cfg(not(windows))]
    Tcp(std::net::TcpListener),
    /// The connections a separate acceptor deals to this thread, where one socket cannot be
    /// shared between threads.
    #[cfg_attr(
        not(any(windows, test)),
        expect(dead_code, reason = "only Windows selects the handoff path")
    )]
    Handoff(Incoming),
    /// A filesystem unix socket.
    #[cfg(unix)]
    Unix(std::os::unix::net::UnixListener),
}

/// The sockets of every serving thread, and the acceptor that feeds them when they share none.
#[derive(Debug)]
pub(super) struct Bound {
    /// One per serving thread.
    pub(super) sockets: Vec<Socket>,
    /// Deals connections to the `Handoff` sockets; `None` when the threads accept for themselves.
    pub(super) acceptor: Option<Acceptor>,
    /// The UDP socket each thread serves HTTP/3 on, in the order of `sockets`; `None` for a
    /// thread that does not run QUIC. Empty when HTTP/3 is not served.
    pub(super) udp: Vec<Option<std::net::UdpSocket>>,
    /// The CPU each thread is pinned to when connections are steered; empty otherwise.
    pub(super) pins: Pins,
}

impl Socket {
    /// The address a TCP socket listens on, or `None` for a unix socket.
    ///
    /// # Errors
    ///
    /// The system cannot report the address.
    #[cfg_attr(
        not(unix),
        expect(
            clippy::unnecessary_wraps,
            clippy::missing_const_for_fn,
            reason = "the `None` arm is the unix socket and the `local_addr` call the TCP \
                      listener, neither of which Windows compiles"
        )
    )]
    pub(super) fn tcp_addr(&self) -> Option<io::Result<std::net::SocketAddr>> {
        match self {
            #[cfg(not(windows))]
            Self::Tcp(listener) => Some(listener.local_addr()),
            Self::Handoff(incoming) => Some(Ok(incoming.local_addr())),
            #[cfg(unix)]
            Self::Unix(_) => None,
        }
    }
}

/// One listening socket per thread, all on `addr`.
///
/// Binding happens here, on the starting thread, so that an address that cannot be bound fails
/// the start before any thread exists, and so that an address with port `0` resolves to one port
/// that every listener then joins.
///
/// With `busy_poll`, every TCP listener carries its socket options before it listens, so every
/// connection it accepts inherits them; [`super::busy_poll::check`] has already refused it
/// everywhere but on a Linux TCP address.
///
/// With `http3`, a TCP address also gets its UDP sockets ([`Bound::udp`]) on the same port, bound
/// here for the same reason; an ephemeral port is one both protocols can take.
///
/// # Errors
///
/// The address cannot be bound on TCP, or on UDP for `http3`, a socket cannot be duplicated, or
/// the kernel refuses a busy-poll option.
pub(super) fn bind(
    addr: &super::ListenAddr,
    threads: NonZeroUsize,
    pins: Pins,
    busy_poll: Option<&BusyPoll>,
    mptcp: Mptcp,
    http3: Option<&Http3>,
) -> Result<Bound, RuntimeFailure> {
    match addr {
        #[cfg(windows)]
        super::ListenAddr::Tcp(addr) => {
            let _ = mptcp;
            let ((incoming, acceptor), udp) = with_udp(*addr, threads, busy_poll, http3, |addr| {
                let (incoming, acceptor) = super::handoff::bind(addr, threads.get())?;
                let local = incoming[0].local_addr();
                Ok(((incoming, acceptor), local))
            })?;
            Ok(Bound {
                sockets: incoming.into_iter().map(Socket::Handoff).collect(),
                acceptor: Some(acceptor),
                udp,
                pins,
            })
        }
        #[cfg(not(windows))]
        super::ListenAddr::Tcp(addr) => {
            let (listeners, udp) = with_udp(*addr, threads, busy_poll, http3, |addr| {
                let listeners = bind_tcp(addr, threads.get(), &pins, busy_poll, mptcp)?;
                let local = listeners[0].local_addr()?;
                Ok((listeners, local))
            })?;
            Ok(Bound {
                sockets: listeners.into_iter().map(Socket::Tcp).collect(),
                acceptor: None,
                udp,
                pins,
            })
        }
        #[cfg(unix)]
        super::ListenAddr::Unix(path) => {
            debug_assert!(
                busy_poll.is_none(),
                "busy polling is refused on a unix socket"
            );
            let listener = super::bind_unix_socket(path)?;
            // The descriptors share one open socket, so connections queue once and whichever
            // thread is idle takes the next.
            let mut sockets = Vec::with_capacity(threads.get());
            for _ in 1..threads.get() {
                sockets.push(Socket::Unix(listener.try_clone()?));
            }
            sockets.push(Socket::Unix(listener));
            Ok(Bound {
                sockets,
                acceptor: None,
                udp: Vec::new(),
                pins,
            })
        }
    }
}

/// Bind TCP on `addr` with `tcp`, and when `http3` is served, UDP beside it on the port TCP got.
fn with_udp<T>(
    addr: std::net::SocketAddr,
    threads: NonZeroUsize,
    busy_poll: Option<&BusyPoll>,
    http3: Option<&Http3>,
    mut tcp: impl FnMut(std::net::SocketAddr) -> io::Result<(T, std::net::SocketAddr)>,
) -> Result<(T, Vec<Option<std::net::UdpSocket>>), RuntimeFailure> {
    match http3 {
        Some(http3) => http3.bind_beside(addr, threads, busy_poll, tcp),
        None => Ok((tcp(addr)?.0, Vec::new())),
    }
}

/// The backlog asked of `listen(2)`; the system clamps it to its own limit.
pub(super) const BACKLOG: i32 = i32::MAX;

#[cfg(any(target_os = "linux", target_os = "android"))]
fn bind_tcp(
    addr: std::net::SocketAddr,
    threads: usize,
    pins: &Pins,
    busy_poll: Option<&BusyPoll>,
    mptcp: Mptcp,
) -> io::Result<Vec<std::net::TcpListener>> {
    use socket2::{Domain, Protocol, Socket, Type};

    // Listener `index` joins the reuseport group `index`-th, which is the number the steering
    // program answers with.
    let listener = |addr: std::net::SocketAddr,
                    index: usize|
     -> io::Result<std::net::TcpListener> {
        #[cfg(target_os = "linux")]
        let socket = if let Some(policy) = mptcp.policy() {
            let created = zenpath::mptcp::linux::create_socket(Domain::for_address(addr), policy)?;
            created.socket.set_nonblocking(false)?;
            created.socket
        } else {
            Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?
        };
        #[cfg(not(target_os = "linux"))]
        let socket = {
            let _ = mptcp;
            Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?
        };
        socket.set_reuse_address(true)?;
        socket.set_reuse_port(true)?;
        #[cfg(target_os = "linux")]
        if let Some(cpu) = pins.cpu(index) {
            super::steering::set_incoming_cpu(&socket, cpu)?;
        }
        // Before `listen`, so no connection is accepted without them.
        #[cfg(target_os = "linux")]
        if let Some(busy_poll) = busy_poll {
            busy_poll.set_on(&socket)?;
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (pins, index, busy_poll);
        socket.bind(&addr.into())?;
        socket.listen(BACKLOG)?;
        Ok(socket.into())
    };

    let first = listener(addr, 0)?;
    // Port 0 asked the system for a port; the other listeners join the one it chose.
    let addr = first.local_addr()?;
    let mut listeners = vec![first];
    for index in 1..threads {
        listeners.push(listener(addr, index)?);
    }
    #[cfg(target_os = "linux")]
    pins.attach(&listeners)?;
    Ok(listeners)
}

#[cfg(not(any(target_os = "linux", target_os = "android", windows)))]
fn bind_tcp(
    addr: std::net::SocketAddr,
    threads: usize,
    _pins: &Pins,
    _busy_poll: Option<&BusyPoll>,
    _mptcp: Mptcp,
) -> io::Result<Vec<std::net::TcpListener>> {
    use socket2::{Domain, Protocol, Socket, Type};

    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    // The address is bound once and shared. `SO_REUSEPORT` would not balance here: the BSDs and
    // macOS deliver every connection to one of the listeners.
    socket.set_reuse_address(true)?;
    socket.bind(&addr.into())?;
    socket.listen(BACKLOG)?;
    let listener: std::net::TcpListener = socket.into();
    let mut listeners = Vec::with_capacity(threads);
    for _ in 1..threads {
        listeners.push(listener.try_clone()?);
    }
    listeners.push(listener);
    Ok(listeners)
}

/// What every serving thread is started from.
#[derive(Debug)]
pub(super) struct Plan<F, W> {
    /// Builds a thread's router, on that thread.
    pub(super) factory: F,
    /// Wraps a thread's router for the platform hosting it; see [`super::serve_cores`].
    pub(super) wrap: W,
    /// Where `WorkerContext::wait_until` runs post-response work.
    pub(super) executor: Arc<AnyExecutor>,
    /// How many connections one thread keeps open before it refuses more, on cleartext and TLS
    /// listeners alike.
    pub(super) max_connections: NonZeroUsize,
    /// The receive ring and fixed-buffer region every thread's `Compio<Ring>` registers, and the
    /// driver, carrying the shared zero-copy and file-table settings, its sockets run on.
    pub(super) io: IoSettings,
    /// The server that answers cleartext TCP connections.
    pub(super) server: HttpServer,
    /// The acceptor, when the listener terminates TLS.
    pub(super) tls: Option<ServerTls>,
    /// HTTP/3, when it is served beside the TLS listener.
    pub(super) http3: Option<Http3Plan>,
}

/// What HTTP/3 needs beyond the sockets in [`Bound::udp`].
#[derive(Debug)]
pub(super) struct Http3Plan {
    /// The settings, certificate and key every thread's QUIC endpoint is built from.
    pub(super) http3: Http3,
    /// Points TLS TCP clients at the UDP port, on every response they get.
    pub(super) alt_svc: AltSvc,
}

/// The serving threads, once started.
#[derive(Debug)]
pub(super) struct Cores {
    /// How many threads were started; each reports on `ready` exactly once.
    pub(super) threads: usize,
    /// A thread reports `Ok` once it is accepting, or why it cannot. A channel that closes before
    /// every thread has reported means one of them died.
    pub(super) ready: Receiver<Result<(), RuntimeFailure>>,
    /// Closes when the last thread has exited.
    pub(super) exited: Receiver<Infallible>,
}

/// Start one serving thread for each of `bound.sockets`, and the acceptor that feeds them if
/// there is one.
///
/// Every thread stops accepting when `stop` closes, lets its open connections finish, and holds a
/// clone of `drain` for as long as it or any request on it is alive. It then keeps its runtime
/// running until `release` closes — once the process has drained — because the work it handed the
/// global executor, a post-response task, may still be sending on the connection pools that
/// runtime drives.
///
/// # Errors
///
/// A thread could not be created.
pub(super) fn start<F, A, W>(
    plan: Plan<F, W>,
    bound: Bound,
    stop: &Receiver<Infallible>,
    drain: &Sender<Infallible>,
    release: &Receiver<Infallible>,
) -> io::Result<Cores>
where
    F: EndpointFactory<ServingThread>,
    A: Endpoint + Clone + 'static,
    W: Fn(F::Endpoint) -> Result<A, RuntimeFailure> + Send + Sync + 'static,
{
    let Bound {
        sockets,
        acceptor,
        udp,
        pins,
    } = bound;
    #[cfg(target_os = "linux")]
    let pins = Arc::new(pins);
    #[cfg(not(target_os = "linux"))]
    let _ = pins;
    let mut udp = udp.into_iter();
    let threads = sockets.len();
    let plan = Arc::new(plan);
    let (ready_tx, ready) = bounded(threads);
    // Nothing is sent: it closes once every thread has dropped its sender.
    let (exited_tx, exited) = bounded::<Infallible>(1);

    if let Some(acceptor) = acceptor {
        let stop = stop.clone();
        let exited = exited_tx.clone();
        thread::Builder::new()
            .name("skyzen-accept".to_owned())
            .spawn(move || {
                acceptor.run(&stop);
                drop(exited);
            })?;
    }

    for (index, socket) in sockets.into_iter().enumerate() {
        let plan = Arc::clone(&plan);
        let stop = stop.clone();
        let drain = drain.clone();
        let release = release.clone();
        let ready = ready_tx.clone();
        let exited = exited_tx.clone();
        let udp = udp.next().flatten();
        #[cfg(target_os = "linux")]
        let pins = Arc::clone(&pins);
        thread::Builder::new()
            .name(format!("skyzen-{index}"))
            .spawn(move || {
                // Before the runtime exists, so everything the thread creates starts on its CPU.
                #[cfg(target_os = "linux")]
                if let Err(error) = pins.pin(index) {
                    let _ = ready.send_blocking(Err(RuntimeFailure::Steering(error)));
                    return;
                }
                work(&plan, socket, udp, stop, drain, &release, &ready);
                drop(exited);
            })?;
    }

    Ok(Cores {
        threads,
        ready,
        exited,
    })
}

/// Register the current serving thread's receive ring and fixed-buffer region and build the
/// endpoint it serves; called inside its runtime, before it accepts.
///
/// The listeners are made with the driver this returns, so every connection shares the thread's
/// receive ring and sends from the region, and the factory is handed it, so the static file cache
/// can read files into it. The router is built here, on the thread that serves it, so it may hold
/// anything.
async fn build<F, A, W>(plan: &Plan<F, W>) -> Result<(Compio<Ring>, A), RuntimeFailure>
where
    F: EndpointFactory<ServingThread>,
    W: Fn(F::Endpoint) -> Result<A, RuntimeFailure>,
{
    let ring = plan.io.register_region().await?;
    let endpoint = plan
        .factory
        .endpoint(ServingThread::on_ring(ring.clone()))
        .await;
    Ok((ring, (plan.wrap)(endpoint)?))
}

/// Build the per-thread HTTP/1.1 and HTTP/2 servers from `plan`.
fn servers<F, W>(plan: &Plan<F, W>) -> (H1, H2) {
    let mut h1 = H1::default().with_max_connections(plan.max_connections);
    let mut h2 = H2::default().with_max_connections(plan.max_connections);
    if let Some(http3) = &plan.http3 {
        let alt_svc = http3.alt_svc.header_value();
        h1 = h1.with_alt_svc(alt_svc.clone());
        h2 = h2.with_alt_svc(alt_svc);
    }
    (h1, h2)
}

/// The body of one serving thread: a compio runtime that serves until `stop` closes and runs until
/// `release` does.
fn work<F, A, W>(
    plan: &Arc<Plan<F, W>>,
    socket: Socket,
    udp: Option<std::net::UdpSocket>,
    stop: Receiver<Infallible>,
    drain: Sender<Infallible>,
    release: &Receiver<Infallible>,
    ready: &Sender<Result<(), RuntimeFailure>>,
) where
    F: EndpointFactory<ServingThread>,
    A: Endpoint + Clone + 'static,
    W: Fn(F::Endpoint) -> Result<A, RuntimeFailure> + Send + Sync + 'static,
{
    let runtime = match plan.io.runtime() {
        Ok(runtime) => Rc::new(runtime),
        Err(error) => {
            let _ = ready.send_blocking(Err(error));
            return;
        }
    };
    let executor = Rc::clone(&runtime);
    let io = plan.io.driver();
    runtime.block_on(async {
        let (ring, endpoint) = match build(plan).await {
            Ok(built) => built,
            Err(error) => {
                let _ = ready.send(Err(error)).await;
                return;
            }
        };
        let endpoint = WithContext {
            endpoint,
            shared: Arc::new(crate::runtime::context::NativeRequestContext {
                worker: WorkerContext::new(Arc::clone(&plan.executor), ShutdownGuard(drain)),
                io: plan.io.clone(),
            }),
        };
        let (h1, h2) = servers(plan);
        // The QUIC endpoint, registered with this thread's runtime before anything reports
        // ready: a certificate QUIC cannot load is a failed start, not a TLS-only server.
        // Every thread's TLS responses advertise it, including one that does not run QUIC itself.
        let http3 = match (&plan.http3, udp) {
            (Some(plan), Some(udp)) => match plan.http3.server(udp, &io) {
                Ok(server) => Some(server),
                Err(error) => {
                    let _ = ready.send(Err(RuntimeFailure::Http3(error))).await;
                    return;
                }
            },
            _ => None,
        };
        let h3_shutdown = {
            let stop = stop.clone();
            async move {
                // Resolves with an error once the sender is dropped.
                let _ = stop.recv().await;
            }
        };
        let shutdown = async move {
            // Resolves with an error once the sender is dropped.
            let _ = stop.recv().await;
        };

        // QUIC and TCP are independent: each drains its own connections once `stop` closes, and
        // the thread, which holds the drain token, ends when both have.
        let h3_endpoint = endpoint.clone();
        let h3 = async move {
            if let Some(server) = http3 {
                server.serve(h3_endpoint, h3_shutdown).await;
            }
        };
        let tcp = async {
            match socket {
                #[cfg(not(windows))]
                Socket::Tcp(listener) => match ring.tcp_listener(listener) {
                    Ok(listener) => {
                        serve_tcp(
                            plan, &h1, &h2, executor, io, listener, endpoint, shutdown, ready,
                        )
                        .await;
                    }
                    Err(error) => {
                        let _ = ready.send(Err(error.into())).await;
                    }
                },
                Socket::Handoff(incoming) => {
                    let listener = incoming.adopted_by(ring);
                    serve_tcp(
                        plan, &h1, &h2, executor, io, listener, endpoint, shutdown, ready,
                    )
                    .await;
                }
                #[cfg(unix)]
                Socket::Unix(listener) => match ring.unix_listener(listener) {
                    Ok(listener) => {
                        if announce(ready).await {
                            serve_cleartext(
                                plan.server,
                                plan.max_connections,
                                &h1,
                                &h2,
                                executor,
                                io,
                                listener,
                                endpoint,
                                shutdown,
                            )
                            .await;
                        }
                    }
                    Err(error) => {
                        let _ = ready.send(Err(error.into())).await;
                    }
                },
            }
        };
        futures_util::future::join(tcp, h3).await;
        // Both servers have returned, and with them the endpoint and the drain token it held.
        // Resolves with an error once the coordinator drops the sender.
        let _ = release.recv().await;
    });
}

/// Announce readiness, then serve `listener` over TCP: through TLS if the plan has it, else in
/// cleartext with the plan's server.
#[expect(
    clippy::too_many_arguments,
    reason = "one serving thread's pieces, each owned by the caller's frame"
)]
async fn serve_tcp<F, W, L, E>(
    plan: &Plan<F, W>,
    h1: &H1,
    h2: &H2,
    executor: Rc<Runtime>,
    io: Compio,
    listener: L,
    endpoint: E,
    shutdown: impl Future<Output = ()> + 'static,
    ready: &Sender<Result<(), RuntimeFailure>>,
) where
    L: Listener<Stream = TcpStream, Addr = std::net::SocketAddr>,
    E: Endpoint + Clone + 'static,
{
    if !announce(ready).await {
        return;
    }
    let listener = NoDelay(listener);
    match &plan.tls {
        // ALPN chooses the protocol on the decrypted stream: `h2` goes straight to `skyzen-h2`,
        // anything else to `skyzen-h1`, both directly over the owned-buffer TLS stream.
        Some(tls) => {
            super::tls::serve(
                executor,
                listener,
                endpoint,
                shutdown,
                tls.clone(),
                plan.max_connections,
                Protocols {
                    io,
                    h1: h1.clone(),
                    h2: h2.clone(),
                },
            )
            .await;
        }
        None => {
            serve_cleartext(
                plan.server,
                plan.max_connections,
                h1,
                h2,
                executor,
                io,
                listener,
                endpoint,
                shutdown,
            )
            .await;
        }
    }
}

/// A TCP listener whose connections send every write at once. With Nagle's algorithm left on, a
/// response's last short segment waits for the client's delayed ACK, about 40 ms on Linux.
#[derive(Debug)]
struct NoDelay<L>(L);

impl<L> Listener for NoDelay<L>
where
    L: Listener,
    L::Stream: TcpOptions,
{
    type Stream = L::Stream;
    type Addr = L::Addr;

    async fn accept(&self) -> io::Result<(Self::Stream, Self::Addr)> {
        let (stream, peer) = self.0.accept().await?;
        stream.set_nodelay(true)?;
        Ok((stream, peer))
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.0.local_addr()
    }
}

/// Recombines already-split read and write halves into a [`Split`] value so a connection whose
/// opening bytes were sniffed over [`ReadOwned`] can be handed straight to `skyzen-h1` or
/// `skyzen-h2` without wrapping the stream.
struct SplitHalves<R, W>(R, W);

impl<R: Read + 'static, W: Write + 'static> Split for SplitHalves<R, W> {
    type ReadHalf = R;
    type WriteHalf = W;

    fn split(self) -> (R, W) {
        (self.0, self.1)
    }
}

/// Counts an open connection on an `Auto` cleartext listener against `max_connections`.
struct ConnSlot(Rc<Cell<usize>>);

impl Drop for ConnSlot {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

/// Outcome of sniffing up to `CLIENT_PREFACE.len()` (24) opening bytes over [`ReadOwned`].
enum Sniffed {
    Http1(BytesMut),
    Http2(BytesMut),
    Closed,
}

/// Read opening bytes on `read` over [`ReadOwned`] (with [`Read::read`] fallback when no ring
/// buffer is lent) to distinguish prior-knowledge HTTP/2 (`CLIENT_PREFACE`) from HTTP/1.1 without
/// placing a copying stream adapter in front of the socket.
///
/// Any byte that diverges from `CLIENT_PREFACE` returns [`Sniffed::Http1`] immediately after the
/// first read, and while waiting on an idle connection `read_owned` pins no buffer of its own on
/// Linux's multishot receive ring.
async fn sniff_cleartext<R: ReadOwned>(
    read: &mut R,
    timer: &Compio,
    timeout: Option<Duration>,
) -> Sniffed {
    let mut buf = BytesMut::with_capacity(CLIENT_PREFACE.len());
    let mut deadline = pin!(async {
        match timeout {
            Some(duration) => timer.sleep(duration).await,
            None => core::future::pending().await,
        }
    });

    while buf.len() < CLIENT_PREFACE.len() {
        let wanted = CLIENT_PREFACE.len() - buf.len();
        let received = {
            let next = pin!(read.read_owned());
            match select(next, deadline.as_mut()).await {
                Either::Left((Ok(received), _)) => received,
                Either::Left((Err(error), _)) => {
                    debug!("cleartext preface sniff failed: {error}");
                    return Sniffed::Closed;
                }
                Either::Right(((), _)) => {
                    debug!("timed out waiting for cleartext request or HTTP/2 preface");
                    return Sniffed::Closed;
                }
            }
        };
        let empty = match received {
            Received::Lent(lent) => {
                buf.extend_from_slice(&lent);
                lent.is_empty()
            }
            Received::Owned(bytes) => {
                let empty = bytes.is_empty();
                buf.extend_from_slice(&bytes);
                empty
            }
            Received::End => true,
            Received::ReadInstead => {
                let scratch = Vec::with_capacity(wanted);
                let next = pin!(read.read(scratch));
                match select(next, deadline.as_mut()).await {
                    Either::Left((BufResult(Ok(0), _), _)) => true,
                    Either::Left((BufResult(Ok(_), filled), _)) => {
                        buf.extend_from_slice(&filled);
                        false
                    }
                    Either::Left((BufResult(Err(error), _), _)) => {
                        debug!("cleartext preface read failed: {error}");
                        return Sniffed::Closed;
                    }
                    Either::Right(((), _)) => {
                        debug!("timed out waiting for cleartext request or HTTP/2 preface");
                        return Sniffed::Closed;
                    }
                }
            }
        };
        if empty {
            return if buf.is_empty() {
                Sniffed::Closed
            } else {
                Sniffed::Http1(buf)
            };
        }
        let check_len = buf.len().min(CLIENT_PREFACE.len());
        if CLIENT_PREFACE[..check_len] != buf[..check_len] {
            return Sniffed::Http1(buf);
        }
    }
    Sniffed::Http2(buf)
}

/// Serve `listener`, TCP or unix, in cleartext with the chosen server.
#[expect(
    clippy::too_many_arguments,
    reason = "one serving thread's pieces, each owned by the caller's frame"
)]
async fn serve_cleartext<L, E>(
    server: HttpServer,
    max_connections: NonZeroUsize,
    h1: &H1,
    h2: &H2,
    executor: Rc<Runtime>,
    io: Compio,
    listener: L,
    endpoint: E,
    shutdown: impl Future<Output = ()> + 'static,
) where
    L: Listener,
    L::Stream: Split + 'static,
    <L::Stream as Split>::ReadHalf: ReadOwned + SpliceRead,
    <L::Stream as Split>::WriteHalf: SendFile + SpliceWrite,
    L::Addr: PeerAddress,
    E: Endpoint + Clone + 'static,
{
    match server {
        HttpServer::Auto => {
            serve_auto_cleartext(
                max_connections,
                h1,
                h2,
                executor,
                io,
                listener,
                endpoint,
                shutdown,
            )
            .await;
        }
        HttpServer::H1 => {
            h1.serve_listener(io, executor, listener, endpoint, shutdown)
                .await;
        }
        HttpServer::H2 => {
            h2.serve_listener(io, executor, listener, endpoint, shutdown)
                .await;
        }
    }
}

/// Accept cleartext connections and route each without copying to [`H1`] or [`H2`].
#[expect(
    clippy::too_many_arguments,
    reason = "one serving thread's pieces, each owned by the caller's frame"
)]
async fn serve_auto_cleartext<L, E>(
    max_connections: NonZeroUsize,
    h1: &H1,
    h2: &H2,
    executor: Rc<Runtime>,
    io: Compio,
    listener: L,
    endpoint: E,
    shutdown: impl Future<Output = ()> + 'static,
) where
    L: Listener,
    L::Stream: Split + 'static,
    <L::Stream as Split>::ReadHalf: ReadOwned + SpliceRead,
    <L::Stream as Split>::WriteHalf: SendFile + SpliceWrite,
    L::Addr: PeerAddress,
    E: Endpoint + Clone + 'static,
{
    let (stop, stopping) = bounded::<Infallible>(1);
    let (live, drained) = bounded::<Infallible>(1);
    let open = Rc::new(Cell::new(0_usize));
    let timeout = h2.config().handshake_timeout;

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
        let peer = peer.socket_addr();
        debug!(?peer, "accepted a cleartext connection");

        open.set(open.get() + 1);
        let slot = ConnSlot(Rc::clone(&open));
        let h1 = h1.clone();
        let h2 = h2.clone();
        let io = io.clone();
        let conn_executor = Rc::clone(&executor);
        let endpoint = endpoint.clone();
        let stopping = stopping.clone();
        let live = live.clone();
        executor
            .spawn_local(async move {
                let _slot = slot;
                let (mut read, write) = stream.split();
                let sniffed = sniff_cleartext(&mut read, &io, timeout).await;
                let stop = async move {
                    let _ = stopping.recv().await;
                };
                match sniffed {
                    Sniffed::Http1(read_buf) => {
                        h1.serve_connection_with_read_buf(
                            io,
                            SplitHalves(read, write),
                            read_buf,
                            peer,
                            endpoint,
                            stop,
                            live,
                        )
                        .await;
                    }
                    Sniffed::Http2(read_buf) => {
                        h2.serve_connection_with_read_buf(
                            io,
                            conn_executor,
                            SplitHalves(read, write),
                            read_buf,
                            peer,
                            endpoint,
                            stop,
                            live,
                        )
                        .await;
                    }
                    Sniffed::Closed => drop(live),
                }
            })
            .detach();
    }

    drop(stop);
    drop(live);
    let _ = drained.recv().await;
}

/// Report that this thread is accepting. `false` when nobody is waiting for the report any more.
async fn announce(ready: &Sender<Result<(), RuntimeFailure>>) -> bool {
    let reported = ready.send(Ok(())).await.is_ok();
    if !reported {
        error!("the runtime stopped waiting for this serving thread to start");
    }
    reported
}

/// An endpoint that hands every request the [`WorkerContext`] of the thread serving it, and the
/// runtime's [`IoSettings`], which a handler extracts to change the operator's live settings.
///
/// The context carries a drain token, so a request in flight, and any post-response work it
/// registers, keeps graceful shutdown waiting. Both are `Send + Sync`: what is the thread's own
/// reached the endpoint through the [`ServingThread`] its factory was handed.
#[derive(Debug, Clone)]
struct WithContext<E> {
    endpoint: E,
    shared: Arc<crate::runtime::context::NativeRequestContext>,
}

impl<E: Endpoint> Endpoint for WithContext<E> {
    type Error = E::Error;

    fn respond(
        &mut self,
        request: &mut Request,
    ) -> impl core::future::Future<Output = Result<Response, Self::Error>> {
        request.extensions_mut().insert(Arc::clone(&self.shared));
        self.endpoint.respond(request)
    }
}

#[cfg(test)]
mod tests {
    use core::convert::Infallible;
    use std::{collections::BTreeSet, num::NonZeroUsize, sync::Arc};

    use async_channel::bounded;
    use executor_core::{smol::SmolGlobal, AnyExecutor};
    use http_kit::{error::BoxHttpError, Body};

    use super::{bind, start, Bound, Cores, Pins, Plan, Socket};
    use crate::runtime::native::handoff;
    use crate::{
        runtime::{
            native::{HttpServer, IoOptions, IoSettings, ListenAddr, RuntimeFailure},
            ServingThread,
        },
        Endpoint, Request, Response,
    };

    /// Serving threads that have all reported ready, and the handles that stop them.
    struct Serving {
        stop: async_channel::Sender<Infallible>,
        drain: async_channel::Sender<Infallible>,
        drained: async_channel::Receiver<Infallible>,
        release: async_channel::Sender<Infallible>,
        cores: Cores,
    }

    impl Serving {
        fn start(bound: Bound, server: HttpServer) -> Self {
            Self::start_with(bound, server, |_: ServingThread| async { ThreadName })
        }

        fn start_with<F: skyzen_core::EndpointFactory<ServingThread>>(
            bound: Bound,
            server: HttpServer,
            factory: F,
        ) -> Self {
            Self::start_io(bound, server, factory, IoOptions::default())
                .expect("every thread is serving")
        }

        /// Start the threads on `options`, or report the first that could not start.
        fn start_io<F: skyzen_core::EndpointFactory<ServingThread>>(
            bound: Bound,
            server: HttpServer,
            factory: F,
            options: IoOptions,
        ) -> Result<Self, RuntimeFailure> {
            let (stop, stopping) = bounded::<Infallible>(1);
            let (drain, drained) = bounded::<Infallible>(1);
            let (release, released) = bounded::<Infallible>(1);
            let max_connections = NonZeroUsize::new(64).unwrap();
            let plan = Plan {
                factory,
                wrap: Ok,
                executor: Arc::new(AnyExecutor::new(SmolGlobal)),
                max_connections,
                io: IoSettings::new(
                    options.driver(),
                    options.recv_ring(max_connections),
                    options.busy_poll,
                ),
                server,
                tls: None,
                http3: None,
            };
            let cores =
                start(plan, bound, &stopping, &drain, &released).expect("start the threads");
            for _ in 0..cores.threads {
                cores.ready.recv_blocking().expect("a thread reports")?;
            }
            Ok(Self {
                stop,
                drain,
                drained,
                release,
                cores,
            })
        }

        /// Stop every thread, wait until each has released its drain token, then let them exit
        /// and wait until each has.
        fn stop(self) {
            drop(self.stop);
            drop(self.drain);
            assert!(self.drained.recv_blocking().is_err());
            drop(self.release);
            assert!(self.cores.exited.recv_blocking().is_err());
        }
    }

    /// The body of a `Connection: close` response over `stream`.
    fn exchange(mut stream: impl std::io::Read + std::io::Write) -> String {
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .expect("write the request");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("read");
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        response
            .rsplit("\r\n\r\n")
            .next()
            .expect("a response body")
            .to_owned()
    }

    /// Answers with the name of the thread that served the request.
    #[derive(Clone)]
    struct ThreadName;

    impl Endpoint for ThreadName {
        type Error = BoxHttpError;

        fn respond(
            &mut self,
            _request: &mut Request,
        ) -> impl core::future::Future<Output = Result<Response, Self::Error>> {
            let thread = std::thread::current();
            let name = thread.name().unwrap_or("unnamed");
            // On Linux the CPU the thread is on follows the name, as `name@cpu`.
            #[cfg(target_os = "linux")]
            let name = format!("{name}@{}", unsafe { libc::sched_getcpu() });
            core::future::ready(Ok(Response::new(Body::from(name))))
        }
    }

    /// A proxy the factory builds from the serving thread it is handed dials its pool from that
    /// thread's driver, and forwards through it.
    #[cfg(feature = "proxy")]
    #[test]
    fn a_proxy_built_from_the_serving_thread_forwards_through_its_pool() {
        use std::io::{Read, Write};

        use crate::{
            proxy::{Proxy, Upstream},
            routing::{CreateRouteNode, Route},
        };

        let origin = std::net::TcpListener::bind("127.0.0.1:0").expect("bind the origin");
        let target: crate::Uri = format!("http://{}", origin.local_addr().unwrap())
            .parse()
            .unwrap();
        let answering = std::thread::spawn(move || {
            let (mut stream, _) = origin.accept().expect("the proxy dials");
            let mut head = Vec::new();
            let mut byte = [0];
            while !head.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).expect("read the request head");
                head.push(byte[0]);
            }
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\norigin",
                )
                .expect("answer");
        });

        let upstream = Upstream::new(&target).expect("upstream");
        let bound = bind(
            &ListenAddr::Tcp("127.0.0.1:0".parse().unwrap()),
            NonZeroUsize::new(1).unwrap(),
            Pins::default(),
            None,
            super::Mptcp::Off,
            None,
        )
        .expect("bind");
        let addr = bound.sockets[0].tcp_addr().unwrap().expect("local addr");
        let serving = Serving::start_with(bound, HttpServer::H1, move |thread: ServingThread| {
            let upstream = upstream.clone();
            async move { Route::new(("/".mount(Proxy::new(&upstream, &thread)),)).build() }
        });

        let body = exchange(std::net::TcpStream::connect(addr).expect("connect"));
        answering.join().expect("the origin answered");
        serving.stop();
        assert_eq!(body, "origin");
    }

    /// The body of an HTTP/2 request over a newly connected TCP socket to `addr`.
    fn exchange_h2_tcp(addr: std::net::SocketAddr) -> String {
        use futures_lite::future::zip;
        use http_kit::StatusCode;
        use http_kit_h2::{handshake_stream, ClientConfig};
        use http_kit_io::{compio::Compio, Dial as _};

        executor_core::compio::Runtime::new()
            .expect("compio runtime")
            .block_on(async move {
                let io = Compio::default();
                let stream = io.connect(addr).await.expect("connect h2c");
                let (send, conn) = handshake_stream(stream, io, ClientConfig::default());
                let mut req = Request::new(Body::empty());
                *req.uri_mut() = format!("http://{addr}/").parse().unwrap();
                let (ran, body) = zip(conn.run(), async move {
                    let resp = send.send(req).await.expect("send h2c");
                    assert_eq!(resp.status(), StatusCode::OK);
                    let bytes = resp.into_body().into_bytes().await.expect("read h2c body");
                    drop(send);
                    bytes
                })
                .await;
                ran.expect("h2c connection");
                String::from_utf8(body.to_vec()).expect("UTF-8 body")
            })
    }

    #[cfg(unix)]
    fn exchange_h2_unix(path: &std::path::Path) -> String {
        use futures_lite::future::zip;
        use http_kit::StatusCode;
        use http_kit_h2::{handshake_stream, ClientConfig};
        use http_kit_io::{compio::Compio, DialUnix as _};

        executor_core::compio::Runtime::new()
            .expect("compio runtime")
            .block_on(async move {
                let io = Compio::default();
                let stream = io.connect_unix(path).await.expect("connect unix h2c");
                let (send, conn) = handshake_stream(stream, io, ClientConfig::default());
                let mut req = Request::new(Body::empty());
                *req.uri_mut() = "http://localhost/".parse().unwrap();
                let (ran, body) = zip(conn.run(), async move {
                    let resp = send.send(req).await.expect("send unix h2c");
                    assert_eq!(resp.status(), StatusCode::OK);
                    let bytes = resp.into_body().into_bytes().await.expect("unix h2c body");
                    drop(send);
                    bytes
                })
                .await;
                ran.expect("unix h2c connection");
                String::from_utf8(body.to_vec()).expect("UTF-8 body")
            })
    }

    fn exchange_tcp(addr: std::net::SocketAddr, server: HttpServer, turn: usize) -> String {
        match server {
            HttpServer::H1 => exchange(std::net::TcpStream::connect(addr).expect("connect")),
            HttpServer::Auto if turn.is_multiple_of(2) => {
                exchange(std::net::TcpStream::connect(addr).expect("connect"))
            }
            HttpServer::H2 | HttpServer::Auto => exchange_h2_tcp(addr),
        }
    }

    /// Four serving threads on one address, and requests that land on more than one of them.
    ///
    /// Each connection goes to the listener the kernel picks, so asking for it over many
    /// connections is what shows the work spreads; a single serving thread would answer every
    /// one under the same name.
    #[test]
    fn connections_land_on_more_than_one_runtime_thread() {
        for server in [HttpServer::Auto, HttpServer::H1, HttpServer::H2] {
            connections_spread_over_threads(server);
        }
    }

    fn connections_spread_over_threads(server: HttpServer) {
        let threads = NonZeroUsize::new(4).unwrap();
        let bound = bind(
            &ListenAddr::Tcp("127.0.0.1:0".parse().unwrap()),
            threads,
            Pins::default(),
            None,
            super::Mptcp::Off,
            None,
        )
        .expect("bind");
        let addr = bound.sockets[0]
            .tcp_addr()
            .expect("a TCP address binds TCP sockets")
            .expect("local addr");
        let serving = Serving::start(bound, server);
        assert_eq!(serving.cores.threads, 4);
        assert_spread(addr, server, serving);
    }

    /// The same, through the acceptor that Windows uses in place of a shared socket.
    #[test]
    fn dealt_connections_land_on_more_than_one_runtime_thread() {
        for server in [HttpServer::Auto, HttpServer::H1, HttpServer::H2] {
            let (incoming, acceptor) =
                handoff::bind("127.0.0.1:0".parse().unwrap(), 4).expect("bind");
            let bound = Bound {
                sockets: incoming.into_iter().map(Socket::Handoff).collect(),
                acceptor: Some(acceptor),
                udp: Vec::new(),
                pins: Pins::default(),
            };
            let addr = bound.sockets[0]
                .tcp_addr()
                .expect("a TCP address")
                .expect("local addr");
            let serving = Serving::start(bound, server);
            assert_spread(addr, server, serving);
        }
    }

    fn assert_spread(addr: std::net::SocketAddr, server: HttpServer, serving: Serving) {
        const CLIENTS: usize = 4;

        let count = if server == HttpServer::H1 { 128 } else { 48 };
        // Concurrent clients keep more than one connection open at once; sequential single-client
        // dials let macOS kqueue's LIFO `EV_ONESHOT` list wake the same newly re-armed thread on
        // every turn when `Runtime` setup between turns takes longer than serving the request.
        let served_by: BTreeSet<String> = std::thread::scope(|scope| {
            std::array::from_fn::<_, CLIENTS, _>(|worker| {
                scope.spawn(move || -> BTreeSet<String> {
                    (worker..count)
                        .step_by(CLIENTS)
                        .map(|turn| exchange_tcp(addr, server, turn))
                        .collect()
                })
            })
            .into_iter()
            .flat_map(|handle| handle.join().expect("client worker"))
            .collect()
        });

        serving.stop();

        assert!(
            served_by.len() > 1,
            "every request landed on one runtime thread under {server:?}: {served_by:?}"
        );
        assert!(served_by.iter().all(|name| name.starts_with("skyzen-")));
    }

    /// A connection made from CPU `c` is accepted by the thread pinned to `c`, whatever the
    /// kernel's hash would have chosen: the client is pinned, and on loopback the SYN is
    /// processed on the sender's CPU, as the kernel's own `reuseport_bpf_cpu` selftest relies on.
    #[test]
    #[cfg(target_os = "linux")]
    fn steered_connections_are_served_by_the_thread_on_the_cpu_that_received_them() {
        use crate::runtime::native::steering::pin_current_thread;

        let threads = 4.min(std::thread::available_parallelism().unwrap().get());
        let cpus = Pins::from_affinity(threads).expect("the process may run on its CPUs");
        let served: Vec<usize> = (0..threads).map(|index| cpus.cpu(index).unwrap()).collect();
        assert!(served.len() >= 2, "steering is only visible with two CPUs");
        let bound = bind(
            &ListenAddr::Tcp("127.0.0.1:0".parse().unwrap()),
            NonZeroUsize::new(served.len()).unwrap(),
            cpus,
            None,
            super::Mptcp::Off,
            None,
        )
        .expect("bind with steering");
        let addr = bound.sockets[0].tcp_addr().unwrap().expect("local addr");
        let serving = Serving::start(bound, HttpServer::H1);

        for (index, &cpu) in served.iter().enumerate() {
            // A fresh thread per CPU, so pinning it leaves the test's own thread alone.
            let bodies = std::thread::spawn(move || {
                pin_current_thread(cpu).expect("pin the client");
                (0..16)
                    .map(|_| exchange(std::net::TcpStream::connect(addr).expect("connect")))
                    .collect::<Vec<_>>()
            })
            .join()
            .expect("client thread");
            for body in bodies {
                assert_eq!(body, format!("skyzen-{index}@{cpu}"));
            }
        }
        serving.stop();
    }

    /// The busy polling a test turns on: options any process may set, so the test holds without
    /// `CAP_NET_ADMIN`.
    #[cfg(target_os = "linux")]
    fn busy_poll() -> crate::runtime::native::BusyPoll {
        crate::runtime::native::BusyPoll {
            timeout: crate::runtime::native::BusyPollTimeout::from_micros(50).unwrap(),
            prefer: false,
            budget: None,
        }
    }

    /// With busy polling on, every serving thread's listener carries the busy-poll options, a
    /// connection it accepts inherits them, and the threads, whose rings register, serve.
    #[test]
    #[cfg(target_os = "linux")]
    fn with_busy_polling_on_every_serving_socket_carries_the_options() {
        use crate::runtime::native::busy_poll::read_socket_options;

        let busy_poll = busy_poll();
        let tcp = ListenAddr::Tcp("127.0.0.1:0".parse().unwrap());

        let accepting = bind(
            &tcp,
            NonZeroUsize::new(1).unwrap(),
            Pins::default(),
            Some(&busy_poll),
            super::Mptcp::Off,
            None,
        )
        .expect("bind");
        let Socket::Tcp(listener) = &accepting.sockets[0] else {
            unreachable!("a Linux TCP address binds a listener per thread")
        };
        let _client = std::net::TcpStream::connect(listener.local_addr().unwrap()).expect("dial");
        let (accepted, _) = listener.accept().expect("accept");
        assert_eq!(read_socket_options(&accepted), (50, false));

        let bound = bind(
            &tcp,
            NonZeroUsize::new(4).unwrap(),
            Pins::default(),
            Some(&busy_poll),
            super::Mptcp::Off,
            None,
        )
        .expect("bind");
        for socket in &bound.sockets {
            let Socket::Tcp(listener) = socket else {
                unreachable!("a Linux TCP address binds a listener per thread")
            };
            assert_eq!(read_socket_options(listener), (50, false));
        }
        let addr = bound.sockets[0].tcp_addr().unwrap().expect("local addr");
        let serving = Serving::start_io(
            bound,
            HttpServer::H1,
            |_: ServingThread| async { ThreadName },
            IoOptions {
                busy_poll: Some(busy_poll),
                ..IoOptions::default()
            },
        )
        .expect("every thread registers its ring");
        let body = exchange(std::net::TcpStream::connect(addr).expect("connect"));
        serving.stop();
        assert!(body.starts_with("skyzen-"), "{body}");
    }

    /// With busy polling off, a listener keeps the kernel's own `SO_BUSY_POLL`, which a socket
    /// starts at from `net.core.busy_read`, and does not prefer busy polling.
    #[test]
    #[cfg(target_os = "linux")]
    fn with_busy_polling_off_the_listeners_keep_the_kernel_defaults() {
        use crate::runtime::native::busy_poll::read_socket_options;

        let busy_read: u32 = std::fs::read_to_string("/proc/sys/net/core/busy_read")
            .expect("read net.core.busy_read")
            .trim()
            .parse()
            .expect("a number");
        let bound = bind(
            &ListenAddr::Tcp("127.0.0.1:0".parse().unwrap()),
            NonZeroUsize::new(2).unwrap(),
            Pins::default(),
            None,
            super::Mptcp::Off,
            None,
        )
        .expect("bind");
        for socket in &bound.sockets {
            let Socket::Tcp(listener) = socket else {
                unreachable!("a Linux TCP address binds a listener per thread")
            };
            assert_eq!(read_socket_options(listener), (busy_read, false));
        }
    }

    /// Preferring busy polling needs `CAP_NET_ADMIN`: with it the listeners carry the preference,
    /// and without it the bind fails naming the capability.
    #[test]
    #[cfg(target_os = "linux")]
    fn preferring_busy_polling_needs_cap_net_admin() {
        use crate::runtime::native::busy_poll::read_socket_options;

        // `CAP_NET_ADMIN` is bit 12 of `CapEff` (`include/uapi/linux/capability.h`).
        let status = std::fs::read_to_string("/proc/self/status").expect("read the status");
        let effective = status
            .lines()
            .find_map(|line| line.strip_prefix("CapEff:"))
            .expect("a CapEff line");
        let net_admin = u64::from_str_radix(effective.trim(), 16).expect("hex") & (1 << 12) != 0;

        let busy_poll = crate::runtime::native::BusyPoll {
            prefer: true,
            ..busy_poll()
        };
        let bound = bind(
            &ListenAddr::Tcp("127.0.0.1:0".parse().unwrap()),
            NonZeroUsize::new(1).unwrap(),
            Pins::default(),
            Some(&busy_poll),
            super::Mptcp::Off,
            None,
        );
        if net_admin {
            let bound = bound.expect("a process with CAP_NET_ADMIN may prefer busy polling");
            let Socket::Tcp(listener) = &bound.sockets[0] else {
                unreachable!("a Linux TCP address binds a listener per thread")
            };
            assert_eq!(read_socket_options(listener), (50, true));
        } else {
            let RuntimeFailure::Listener(error) =
                bound.expect_err("only CAP_NET_ADMIN may prefer busy polling")
            else {
                panic!("a busy-poll option the kernel refuses is a listener failure");
            };
            assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
            assert!(error.to_string().contains("CAP_NET_ADMIN"), "{error}");
        }
    }

    /// A unix socket is served by the same threads under every server mode, and the file goes away
    /// with the socket's owner, not with a connection.
    #[test]
    #[cfg(unix)]
    fn a_unix_socket_is_served_by_the_serving_threads() {
        for (index, server) in [HttpServer::Auto, HttpServer::H1, HttpServer::H2]
            .into_iter()
            .enumerate()
        {
            let path = std::env::temp_dir()
                .join(format!("skyzen-cores-{}-{index}.sock", std::process::id()));
            let sockets = bind(
                &ListenAddr::Unix(path.clone()),
                NonZeroUsize::new(2).unwrap(),
                Pins::default(),
                None,
                super::Mptcp::Off,
                None,
            )
            .expect("bind the unix socket");
            let serving = Serving::start(sockets, server);

            match server {
                HttpServer::H1 => {
                    let body =
                        exchange(std::os::unix::net::UnixStream::connect(&path).expect("connect"));
                    assert!(body.starts_with("skyzen-"), "{server:?}: {body}");
                }
                HttpServer::H2 => {
                    let body = exchange_h2_unix(&path);
                    assert!(body.starts_with("skyzen-"), "{server:?}: {body}");
                }
                HttpServer::Auto => {
                    let b1 =
                        exchange(std::os::unix::net::UnixStream::connect(&path).expect("connect"));
                    let b2 = exchange_h2_unix(&path);
                    assert!(b1.starts_with("skyzen-"), "{server:?}: {b1}");
                    assert!(b2.starts_with("skyzen-"), "{server:?}: {b2}");
                }
            }

            serving.stop();
            std::fs::remove_file(&path).expect("the socket file is ours to remove");
        }
    }

    /// With `--fixed-buffers`, every serving thread registers its region before it accepts, and a
    /// static file its cache read into the region is served whole over TCP, by every server mode:
    /// `skyzen-h1` and `skyzen-h2` write it zero-copy from the region.
    #[cfg(all(target_os = "linux", feature = "static-files"))]
    #[test]
    fn a_static_file_in_the_region_is_served_whole_over_tcp() {
        use crate::{routing::Route, static_files::StaticDir};

        /// Chinese, Japanese and Korean, so the body is checked as text that is not ASCII.
        const CJK: &str = "你好，世界。こんにちは、世界。안녕하세요, 세계.";

        let dir = tempfile::tempdir().unwrap();
        // Above the threshold below, below the cache's inline limit, and well inside the region.
        let document = CJK.repeat(128);
        std::fs::write(dir.path().join("index.html"), &document).unwrap();
        let root = Arc::new(dir.path().to_path_buf());
        for server in [HttpServer::Auto, HttpServer::H1, HttpServer::H2] {
            let bound = bind(
                &ListenAddr::Tcp("127.0.0.1:0".parse().unwrap()),
                NonZeroUsize::new(2).unwrap(),
                Pins::default(),
                None,
                super::Mptcp::Off,
                None,
            )
            .expect("bind");
            let addr = bound.sockets[0].tcp_addr().unwrap().expect("local addr");
            let root = Arc::clone(&root);
            let factory = move |thread: ServingThread| {
                let root = Arc::clone(&root);
                async move { Route::new((StaticDir::new("/", root.as_path(), &thread),)).build() }
            };
            let options = IoOptions {
                // Two threads' regions stay inside a container's default `RLIMIT_MEMLOCK`, 64 KiB,
                // and each holds the document with room for its response's head.
                fixed_buffers: Some(16 * 1024),
                zero_copy_threshold: Some(1024),
                ..IoOptions::default()
            };
            let serving = Serving::start_io(bound, server, factory, options)
                .expect("every thread registers its region and serves");
            // The first fills the cache of the thread that takes it; the rest are served from a
            // cache, on whichever thread the kernel hands each connection to.
            let bodies: Vec<String> = (0..4)
                .map(|turn| exchange_tcp(addr, server, turn))
                .collect();
            serving.stop();
            for body in bodies {
                assert_eq!(body, document, "{server:?}");
            }
        }
    }

    /// A Linux `IPPROTO_MPTCP` listener accepts both MPTCP and standard single-path TCP clients
    /// across per-core `SO_REUSEPORT` sockets.
    #[cfg(target_os = "linux")]
    #[test]
    fn mptcp_listener_accepts_both_mptcp_and_tcp_clients() {
        let bound = bind(
            &ListenAddr::Tcp("127.0.0.1:0".parse().unwrap()),
            NonZeroUsize::new(2).unwrap(),
            Pins::default(),
            None,
            super::Mptcp::Auto,
            None,
        )
        .expect("bind MPTCP listener");
        let addr = bound.sockets[0].tcp_addr().unwrap().expect("local addr");
        let serving = Serving::start(bound, HttpServer::H1);

        // Standard single-path TCP client.
        let tcp_body = exchange(std::net::TcpStream::connect(addr).expect("tcp connect"));
        assert!(tcp_body.starts_with("skyzen-"), "{tcp_body}");

        // MPTCP client (falls back cleanly when kernel lacks MPTCP).
        let created = zenpath::mptcp::linux::create_socket(
            socket2::Domain::IPV4,
            zenpath::MptcpPolicy::Preferred(zenpath::MultipathService::Handover),
        )
        .expect("create MPTCP client socket");
        created.socket.set_nonblocking(false).unwrap();
        created.socket.connect(&addr.into()).expect("mptcp connect");
        let mptcp_body = exchange(std::net::TcpStream::from(created.socket));
        assert!(mptcp_body.starts_with("skyzen-"), "{mptcp_body}");

        serving.stop();
    }

    /// A TCP connection is served with Nagle's algorithm off.
    #[test]
    fn accepted_tcp_connections_send_without_delay() {
        use http_kit_io::{compio::Compio, Dial as _, Listen as _, Listener, TcpOptions};

        executor_core::compio::Runtime::new()
            .expect("compio runtime")
            .block_on(async {
                let io = Compio::default();
                let listener = super::NoDelay(
                    io.bind_tcp("127.0.0.1:0".parse().unwrap())
                        .expect("bind loopback"),
                );
                let addr = listener.local_addr().expect("local addr");
                let (accepted, client) =
                    futures_util::future::join(listener.accept(), io.connect(addr)).await;
                let _client = client.expect("connect");
                let (stream, _peer) = accepted.expect("accept");
                assert!(stream.nodelay().expect("read TCP_NODELAY"));
            });
    }
}
