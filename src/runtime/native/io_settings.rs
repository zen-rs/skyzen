//! The operator's settings for the serving threads' I/O: the provided buffer ring each thread's
//! compio runtime receives into, the size from which a write is sent zero-copy, the size of
//! each ring's registered file table, the size of each ring's region of registered buffers, and
//! busy polling.
//!
//! Each is set like every other startup setting of the native runtime, by a flag that beats an
//! environment variable (`--steering`/`SKYZEN_STEERING`):
//!
//! | Flag | Variable | Default |
//! |---|---|---|
//! | `--recv-buffers <count>` | `SKYZEN_RECV_BUFFERS` | the thread's share of the connection limit |
//! | `--recv-buffer-len <bytes>` | `SKYZEN_RECV_BUFFER_LEN` | compio's, 8 KiB |
//! | `--zero-copy-threshold <bytes>` | `SKYZEN_ZERO_COPY_THRESHOLD` | [`ZeroCopySend::DEFAULT_THRESHOLD`] |
//! | `--file-table-slots <count>` | `SKYZEN_FILE_TABLE_SLOTS` | [`FileTable::DEFAULT_SLOTS`] |
//! | `--fixed-buffers <bytes>` | `SKYZEN_FIXED_BUFFERS` | `0`, no region |
//! | `--busy-poll <µs>` | `SKYZEN_BUSY_POLL` | off |
//! | `--busy-poll-prefer <true\|false>` | `SKYZEN_BUSY_POLL_PREFER` | `false` |
//! | `--busy-poll-budget <packets>` | `SKYZEN_BUSY_POLL_BUDGET` | the kernel's, 8 |
//! | `--mptcp [off\|auto\|on]` | `SKYZEN_MPTCP` | `off` |
//!
//! Busy polling (see [`BusyPoll`]) is on exactly when `--busy-poll` sets its timeout; the other
//! two refine it, and setting either without it stops startup. It is fixed for the life of the
//! process: each thread registers its ring when it builds its runtime, and the sockets take their
//! options when they are bound.
//!
//! The receive ring is fixed when a thread starts serving: `http-kit-io` registers it on its own
//! buffer group before the thread accepts, and a provided buffer ring cannot be resized. On Linux
//! each serving thread creates, registers and drives its `io_uring` alone, so the ring is set up
//! with `IORING_SETUP_SINGLE_ISSUER`, `IORING_SETUP_DEFER_TASKRUN` and
//! `IORING_SETUP_TASKRUN_FLAG`: completion `task_work` runs inside the thread's next
//! `io_uring_enter` wait instead of interrupting user space per arrival, and `IORING_SQ_TASKRUN`
//! makes non-blocking submits carry `IORING_ENTER_GETEVENTS` whenever deferred completions are
//! pending. Kernels before Linux 6.1 step down to `IORING_SETUP_SINGLE_ISSUER` alone, and kernels
//! before 6.0 (or hosts where `io_uring` itself is blocked) fall back to compio's default setup
//! rather than dropping an `io_uring`-capable kernel onto `epoll`. The receive ring requests
//! incremental consumption (`IOU_PBUF_RING_INC`): a receive takes only the bytes it needs from
//! a buffer and the next continues in it, so many small reads share one buffer. Kernels before
//! Linux 6.12 reject that, and `http-kit-io` currently registers whole-buffer rings until upstream
//! `compio` exposes `Extra::buffer_more` (`zen-rs/http-kit#196`). The
//! other two are shared handles, like
//! [`StaticCacheSettings`](crate::static_files::StaticCacheSettings): every serving thread's
//! driver holds a clone of the same two, and a handler that extracts [`IoSettings`] changes them
//! for every thread at once. A new zero-copy threshold applies to the next write of every
//! connection; a new file-table size applies to rings that register their table afterwards, which
//! a serving thread does when its first connection arrives, so on a running server only `0` (no
//! slots for connections created afterwards) still changes anything.
//!
//! The region of registered buffers is fixed when a thread starts serving, like the receive ring:
//! before it accepts, each serving thread maps a region of `--fixed-buffers` bytes and registers
//! it as its ring's one registered buffer, which a ring does once. The kernel pins every thread's
//! region and charges it to `RLIMIT_MEMLOCK` unless the process has `CAP_IPC_LOCK`, so a size the
//! limit refuses stops startup. The thread hands the driver carrying its region to the endpoint
//! factory in its [`ServingThread`](crate::runtime::ServingThread), and a
//! [`StaticDir`](crate::static_files::StaticDir) built from it reads a file it keeps in memory into
//! the region when the file is at least the zero-copy threshold, so that a zero-copy write of
//! those bytes then goes out from registered memory, which nothing pins
//! or charges per send. A response's head copied in beside its body makes such a write two
//! slices, which the kernel takes from a registered buffer from Linux 6.15; before it the write is
//! sent zero-copy as it would be without a region. A file that does not fit the space left is
//! read into memory of its own.
//!
//! All of it matters on Linux over `io_uring` only; elsewhere the values are accepted and unused,
//! except busy polling, which refuses to start where it cannot be had.

use core::{
    future::{ready, Future},
    num::{NonZeroU16, NonZeroUsize},
    str::FromStr,
};
use std::fmt::Display;

use http_kit::http_error;
use http_kit_io::compio::{Compio, FileTable, FixedBuffers, Ring, ZeroCopySend};
use skyzen_core::Extractor;
use tracing::info;

use super::{busy_poll::BusyPoll, mptcp::Mptcp, RuntimeFailure};
use crate::StatusCode;

/// The I/O settings the flags and environment asked for, before the runtime starts.
///
/// `None` is the default for that setting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IoOptions {
    /// How many buffers each serving thread's receive ring holds (`--recv-buffers`).
    pub recv_buffers: Option<NonZeroU16>,
    /// How many bytes each of those buffers holds (`--recv-buffer-len`).
    pub recv_buffer_len: Option<NonZeroUsize>,
    /// The fewest bytes a write sends zero-copy (`--zero-copy-threshold`).
    pub zero_copy_threshold: Option<usize>,
    /// How many sockets each ring's file table holds (`--file-table-slots`).
    pub file_table_slots: Option<u32>,
    /// How many bytes each ring's region of registered buffers holds (`--fixed-buffers`).
    pub fixed_buffers: Option<usize>,
    /// Busy polling, when `--busy-poll` turns it on; `None` is off.
    pub busy_poll: Option<BusyPoll>,
    /// Whether TCP listeners accept Multipath TCP (`--mptcp` / `SKYZEN_MPTCP`).
    pub mptcp: Mptcp,
}

/// Default buffer length of each entry in the receive ring (`8 KiB`), matching
/// [`http_kit_io::compio::RecvRing::DEFAULT_BUFFER_LEN`].
const DEFAULT_RECV_BUFFER_LEN: NonZeroUsize = http_kit_io::compio::RecvRing::DEFAULT_BUFFER_LEN;

impl IoOptions {
    /// The driver every serving thread runs its sockets on, holding the two shared handles these
    /// options start at and the size each thread's region is registered with.
    #[must_use]
    pub(crate) fn driver(&self) -> Compio {
        Compio::default()
            .with_zero_copy(ZeroCopySend::new(
                self.zero_copy_threshold
                    .unwrap_or(ZeroCopySend::DEFAULT_THRESHOLD),
            ))
            .with_file_table(FileTable::new(
                self.file_table_slots.unwrap_or(FileTable::DEFAULT_SLOTS),
            ))
            .with_fixed_buffers(
                self.fixed_buffers
                    .map_or_else(FixedBuffers::default, FixedBuffers::new),
            )
    }

    /// The receive ring of a thread that keeps up to `connections` open.
    ///
    /// Unless the operator sized it, the ring holds one buffer per connection the thread may keep
    /// open, so every open connection can have an arrival waiting to be read before a receive has
    /// to fall back to a buffer of its own (compio's default of 8 runs out at the ninth).
    pub(crate) fn recv_ring(&self, connections: NonZeroUsize) -> RecvRing {
        let buffers = self.recv_buffers.unwrap_or_else(|| {
            let connections = u16::try_from(connections.get()).expect(
                "a thread's share of the connection limit fits a ring, whose count is a u16",
            );
            NonZeroU16::new(connections).expect("the share is not zero")
        });
        RecvRing {
            buffers,
            buffer_len: self.recv_buffer_len.unwrap_or(DEFAULT_RECV_BUFFER_LEN),
        }
    }
}

/// Parse the I/O settings from the command line, falling back per setting to its environment
/// variable; see the module documentation for the names.
///
/// # Panics
///
/// A value that does not parse kills the process at startup, like every other malformed setting,
/// as does a busy-poll preference or budget without `--busy-poll`.
#[must_use]
pub fn apply_io_overrides(args: impl IntoIterator<Item = String>) -> IoOptions {
    let args: Vec<String> = args.into_iter().skip(1).collect();
    let prefer = setting(
        &args,
        "--busy-poll-prefer",
        skyzen_core::BUSY_POLL_PREFER_ENV,
    );
    let budget = setting(
        &args,
        "--busy-poll-budget",
        skyzen_core::BUSY_POLL_BUDGET_ENV,
    );
    let timeout = setting(&args, "--busy-poll", skyzen_core::BUSY_POLL_ENV);
    assert!(
        timeout.is_some() || (prefer.is_none() && budget.is_none()),
        "--busy-poll-prefer and --busy-poll-budget refine busy polling, which is off: set its \
         timeout with --busy-poll or SKYZEN_BUSY_POLL"
    );
    let busy_poll = timeout.map(|timeout| BusyPoll {
        timeout,
        prefer: prefer.unwrap_or(false),
        budget,
    });
    IoOptions {
        recv_buffers: setting(&args, "--recv-buffers", "SKYZEN_RECV_BUFFERS"),
        recv_buffer_len: setting(&args, "--recv-buffer-len", "SKYZEN_RECV_BUFFER_LEN"),
        zero_copy_threshold: setting(&args, "--zero-copy-threshold", "SKYZEN_ZERO_COPY_THRESHOLD"),
        file_table_slots: setting(&args, "--file-table-slots", "SKYZEN_FILE_TABLE_SLOTS"),
        fixed_buffers: setting(&args, "--fixed-buffers", "SKYZEN_FIXED_BUFFERS"),
        busy_poll,
        mptcp: mptcp_setting(&args),
    }
}

/// Parse `--mptcp` (bare flag means `Mptcp::On`, or `--mptcp <off|auto|on>` /
/// `--mptcp=<off|auto|on>`), falling back to `SKYZEN_MPTCP`, defaulting to [`Mptcp::Off`].
fn mptcp_setting(args: &[String]) -> Mptcp {
    const FLAG: &str = "--mptcp";
    const ENV: &str = "SKYZEN_MPTCP";

    let mut flag_value: Option<String> = None;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if let Some(inline) = arg
            .strip_prefix(FLAG)
            .and_then(|rest| rest.strip_prefix('='))
        {
            flag_value = Some(inline.to_owned());
        } else if arg == FLAG {
            match args.get(index + 1) {
                Some(next) if !next.starts_with('-') => {
                    flag_value = Some(next.clone());
                    index += 1;
                }
                _ => {
                    flag_value = Some("on".to_owned());
                }
            }
        }
        index += 1;
    }

    let (value, origin) = match flag_value {
        Some(value) => (value, FLAG),
        None => match std::env::var(ENV) {
            Ok(value) => (value, ENV),
            Err(std::env::VarError::NotPresent) => return Mptcp::Off,
            Err(error) => panic!("{ENV} is not valid text: {error}"),
        },
    };
    let parsed = value
        .parse()
        .unwrap_or_else(|error| panic!("invalid {origin} `{value}`: {error}"));
    info!("{origin} set to {value}");
    parsed
}

/// The value `flag` (`--flag value` or `--flag=value`, the last one winning) or else `env` gives.
fn setting<T>(args: &[String], flag: &str, env: &str) -> Option<T>
where
    T: FromStr,
    T::Err: Display,
{
    let mut value = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if let Some(inline) = arg
            .strip_prefix(flag)
            .and_then(|rest| rest.strip_prefix('='))
        {
            value = Some(inline.to_owned());
        } else if arg == flag {
            value = Some(
                args.next()
                    .unwrap_or_else(|| panic!("{flag} expects a value after it"))
                    .clone(),
            );
        }
    }
    let (value, origin) = match value {
        Some(value) => (value, flag),
        None => match std::env::var(env) {
            Ok(value) => (value, env),
            Err(std::env::VarError::NotPresent) => return None,
            Err(error) => panic!("{env} is not valid text: {error}"),
        },
    };
    let parsed = value
        .parse()
        .unwrap_or_else(|error| panic!("invalid {origin} `{value}`: {error}"));
    info!("{origin} set to {value}");
    Some(parsed)
}

/// The provided buffer ring a serving thread's `http-kit-io` driver receives into: `buffers`
/// buffers (rounded up to a power of two, capped at `32768`) of `buffer_len` bytes each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecvRing {
    buffers: NonZeroU16,
    buffer_len: NonZeroUsize,
}

impl RecvRing {
    /// How many buffers the ring holds, as asked of `http-kit-io`.
    #[must_use]
    pub const fn buffers(&self) -> NonZeroU16 {
        self.buffers
    }

    /// How many bytes each buffer holds.
    #[must_use]
    pub const fn buffer_len(&self) -> NonZeroUsize {
        self.buffer_len
    }
}

/// The serving threads' I/O settings, as the runtime runs them.
///
/// The native runtime puts them into every request it serves. Extract it in a handler to read
/// them, or to change the two that are shared live (see the module documentation for which change
/// takes effect when):
///
/// ```rust,no_run
/// use skyzen::runtime::native::IoSettings;
///
/// async fn set_zero_copy(io: IoSettings) -> &'static str {
///     io.zero_copy().set_threshold(64 * 1024);
///     "ok"
/// }
/// ```
#[derive(Debug, Clone)]
pub struct IoSettings {
    driver: Compio,
    recv_ring: RecvRing,
    busy_poll: Option<BusyPoll>,
    mptcp: Mptcp,
}

http_error!(
    /// The runtime did not put its I/O settings into this request.
    pub IoSettingsNotConfigured,
    StatusCode::INTERNAL_SERVER_ERROR,
    "I/O settings are not available: they are provided by the built-in native runtime, not by \
     an embedding host."
);

impl IoSettings {
    /// The settings a runtime with `driver`, `recv_ring` and `busy_poll` serves on.
    pub(crate) const fn new(
        driver: Compio,
        recv_ring: RecvRing,
        busy_poll: Option<BusyPoll>,
    ) -> Self {
        Self {
            driver,
            recv_ring,
            busy_poll,
            mptcp: Mptcp::Off,
        }
    }

    /// Records the [`Mptcp`] listener mode the runtime started with.
    pub(crate) const fn with_mptcp(mut self, mptcp: Mptcp) -> Self {
        self.mptcp = mptcp;
        self
    }

    /// The threshold from which a write is sent zero-copy, shared by every serving thread.
    #[must_use]
    pub const fn zero_copy(&self) -> &ZeroCopySend {
        self.driver.zero_copy()
    }

    /// The size of each ring's registered file table, shared by every serving thread.
    #[must_use]
    pub const fn file_table(&self) -> &FileTable {
        self.driver.file_table()
    }

    /// The receive ring every serving thread's runtime was built with.
    #[must_use]
    pub const fn recv_ring(&self) -> RecvRing {
        self.recv_ring
    }

    /// How many bytes each serving thread's ring registered as its region of registered buffers
    /// when the thread started; `0` is no region. Fixed for the process, since a ring registers
    /// its region once.
    #[must_use]
    pub fn fixed_buffers(&self) -> usize {
        self.driver.fixed_buffers().bytes()
    }

    /// Busy polling as every serving thread's ring and socket runs it; `None` is off.
    #[must_use]
    pub const fn busy_poll(&self) -> Option<BusyPoll> {
        self.busy_poll
    }

    /// Multipath TCP listener mode (`--mptcp` / `SKYZEN_MPTCP`).
    #[must_use]
    pub const fn mptcp(&self) -> Mptcp {
        self.mptcp
    }

    /// The driver that holds the shared settings alone: a serving thread's timers and QUIC socket
    /// run on it. A thread's listeners, and the [`ServingThread`](crate::runtime::ServingThread)
    /// its factory is handed, take [`register_region`](Self::register_region)'s instead.
    pub(crate) fn driver(&self) -> Compio {
        self.driver.clone()
    }

    /// Register the current serving thread's provided receive ring ([`recv_ring`](Self::recv_ring))
    /// and region of [`fixed_buffers`](Self::fixed_buffers) bytes on its ring, and return the
    /// driver its listeners are made with, so every connection they accept shares that receive
    /// ring and sends from the region. On a ring compio put on polling or a platform other than
    /// Linux, nothing is registered; with a `fixed_buffers` size of `0`, no fixed-buffer region is
    /// registered.
    ///
    /// Called once per thread, inside the runtime [`runtime`](Self::runtime) built for it,
    /// before it accepts.
    ///
    /// # Errors
    ///
    /// The receive ring or fixed-buffer region cannot be mapped, or the kernel refuses to register
    /// it (for `--fixed-buffers`, over `RLIMIT_MEMLOCK`).
    pub(super) async fn register_region(&self) -> Result<Compio<Ring>, RuntimeFailure> {
        let fixed = self.fixed_buffers() > 0;
        self.driver
            .clone()
            .with_recv_ring(http_kit_io::compio::RecvRing::new(
                self.recv_ring.buffers,
                self.recv_ring.buffer_len,
            ))
            .register_fixed_region()
            .await
            .map_err(|error| {
                if fixed {
                    RuntimeFailure::FixedBuffers(error)
                } else {
                    RuntimeFailure::Listener(error)
                }
            })
    }

    /// A serving thread's runtime, its `io_uring` configured for single-issuer deferred
    /// `task_work` on Linux and registered to busy-poll when [`busy_poll`](Self::busy_poll) is on.
    ///
    /// Called on the thread that runs the runtime, which is the only one its ring takes a
    /// registration from.
    ///
    /// # Errors
    ///
    /// The runtime cannot be created, or busy polling is on and the ring cannot be registered.
    pub(super) fn runtime(&self) -> Result<executor_core::compio::Runtime, RuntimeFailure> {
        let proactor = compio::driver::ProactorBuilder::new();
        #[cfg(target_os = "linux")]
        let runtime = build_linux_runtime(&proactor)?;
        #[cfg(not(target_os = "linux"))]
        let runtime = compio::runtime::Runtime::builder()
            .with_proactor(proactor)
            .build()?;
        if let Some(busy_poll) = &self.busy_poll {
            #[cfg(target_os = "linux")]
            busy_poll
                .register(&runtime)
                .map_err(RuntimeFailure::BusyPoll)?;
            #[cfg(not(target_os = "linux"))]
            {
                let _ = busy_poll;
                return Err(RuntimeFailure::BusyPoll(
                    super::busy_poll::BusyPollError::NotLinux,
                ));
            }
        }
        Ok(runtime)
    }
}

/// Which single-thread `io_uring` setup flags an attempt asks the kernel for.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RingFlags {
    /// Pin `io_uring` submissions and registrations to the creating thread (Linux 6.0+), forcing
    /// `DriverType::IoUring` so an unknown setup flag reports `EINVAL` instead of letting compio's
    /// fusion driver fall back to `epoll`.
    single_issuer: bool,
    /// Defer completion `task_work` into `io_uring_enter` with `IORING_SQ_TASKRUN` exposed to
    /// non-blocking submits (Linux 6.1+; requires `single_issuer`).
    defer_taskrun: bool,
}

#[cfg(target_os = "linux")]
fn build_with_step_down<T>(
    mut attempt: impl FnMut(RingFlags) -> std::io::Result<T>,
) -> std::io::Result<T> {
    const DEFERRED: RingFlags = RingFlags {
        single_issuer: true,
        defer_taskrun: true,
    };
    const SINGLE_ISSUER: RingFlags = RingFlags {
        single_issuer: true,
        defer_taskrun: false,
    };
    const PLAIN: RingFlags = RingFlags {
        single_issuer: false,
        defer_taskrun: false,
    };

    match attempt(DEFERRED) {
        Ok(built) => Ok(built),
        Err(err) if err.raw_os_error() == Some(libc::EINVAL) => {
            attempt(SINGLE_ISSUER).or_else(|_| attempt(PLAIN))
        }
        Err(_) => attempt(PLAIN),
    }
}

#[cfg(target_os = "linux")]
fn build_linux_runtime(
    base: &compio::driver::ProactorBuilder,
) -> std::io::Result<executor_core::compio::Runtime> {
    build_with_step_down(|flags| {
        let mut proactor = base.clone();
        if flags.single_issuer {
            proactor
                .driver_type(compio::driver::DriverType::IoUring)
                .single_issuer(true);
            if flags.defer_taskrun {
                proactor.defer_taskrun(true).taskrun_flag(true);
            }
        }
        compio::runtime::Runtime::builder()
            .with_proactor(proactor)
            .build()
    })
}

impl Extractor for IoSettings {
    type Error = IoSettingsNotConfigured;

    // A synchronous clone out of the extensions, so the future is ready on creation.
    fn extract(
        request: &mut crate::Request,
    ) -> impl Future<Output = Result<Self, Self::Error>> + Send {
        let extensions = request.extensions();
        let found = extensions
            .get::<std::sync::Arc<crate::runtime::context::NativeRequestContext>>()
            .map(|shared| shared.io.clone())
            .or_else(|| extensions.get::<Self>().cloned());
        ready(found.ok_or_else(IoSettingsNotConfigured::new))
    }
}

#[cfg(test)]
mod tests {
    use core::num::{NonZeroU16, NonZeroUsize};

    use serial_test::serial;

    use super::{apply_io_overrides, IoOptions};
    use crate::runtime::native::{BusyPoll, BusyPollTimeout};

    fn args(list: &[&str]) -> Vec<String> {
        core::iter::once("app")
            .chain(list.iter().copied())
            .map(str::to_owned)
            .collect()
    }

    #[test]
    #[serial]
    fn unset_settings_take_their_defaults() {
        let options = apply_io_overrides(args(&[]));
        assert_eq!(options, IoOptions::default());
        let ring = options.recv_ring(NonZeroUsize::new(1024).unwrap());
        assert_eq!(ring.buffers().get(), 1024);
        assert_eq!(ring.buffer_len().get(), 8 * 1024);
        let driver = options.driver();
        assert_eq!(
            driver.zero_copy().threshold(),
            http_kit_io::compio::ZeroCopySend::DEFAULT_THRESHOLD
        );
        assert_eq!(
            driver.file_table().slots(),
            http_kit_io::compio::FileTable::DEFAULT_SLOTS
        );
        assert_eq!(driver.fixed_buffers().bytes(), 0, "no region unless asked");
    }

    #[test]
    #[serial]
    fn the_region_size_comes_from_the_variable_and_the_flag_beats_it() {
        // SAFETY: the test is serial, so no other thread reads the environment meanwhile.
        unsafe { std::env::set_var("SKYZEN_FIXED_BUFFERS", "2097152") };
        let from_variable = apply_io_overrides(args(&[]));
        let from_flag = apply_io_overrides(args(&["--fixed-buffers", "4194304"]));
        // SAFETY: as above.
        unsafe { std::env::remove_var("SKYZEN_FIXED_BUFFERS") };
        assert_eq!(from_variable.fixed_buffers, Some(2_097_152));
        assert_eq!(from_flag.fixed_buffers, Some(4_194_304));
        let settings = super::IoSettings::new(
            from_flag.driver(),
            from_flag.recv_ring(NonZeroUsize::MIN),
            None,
        );
        assert_eq!(settings.fixed_buffers(), 4_194_304);
    }

    #[test]
    #[serial]
    #[should_panic(expected = "invalid --fixed-buffers `1M`")]
    fn a_region_size_that_is_not_a_byte_count_stops_the_process() {
        let _ = apply_io_overrides(args(&["--fixed-buffers=1M"]));
    }

    /// The driver a serving thread built from `options` makes its listeners with, once its ring
    /// registered what `options` asks for. Called inside that thread's runtime.
    async fn serving_thread_ring(options: IoOptions) -> http_kit_io::compio::Compio<super::Ring> {
        super::IoSettings::new(options.driver(), options.recv_ring(NonZeroUsize::MIN), None)
            .register_region()
            .await
            .expect("the ring registers its region")
    }

    /// With a size of `0` a ring registers no region; off Linux no ring registers one at all, so
    /// asking for one there still starts.
    #[test]
    fn a_ring_asked_for_no_region_registers_none() {
        #[cfg(target_os = "linux")]
        let options = IoOptions::default();
        #[cfg(not(target_os = "linux"))]
        let options = IoOptions {
            fixed_buffers: Some(1024 * 1024),
            ..IoOptions::default()
        };
        crate::runtime::testing::block_on(async {
            let ring = serving_thread_ring(options).await;
            #[cfg(target_os = "linux")]
            assert!(ring.fixed_region().is_none());
            #[cfg(not(target_os = "linux"))]
            let _ = ring;
        });
    }

    /// A serving thread's ring registers a region of the size asked for.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_serving_thread_registers_a_region_of_the_size_asked_for() {
        crate::runtime::testing::block_on(async {
            // Inside a container's default `RLIMIT_MEMLOCK`, 64 KiB.
            const BYTES: usize = 16 * 1024;
            let ring = serving_thread_ring(IoOptions {
                fixed_buffers: Some(BYTES),
                ..IoOptions::default()
            })
            .await;
            let region = ring
                .fixed_region()
                .expect("an io_uring ring registers the region asked for");
            assert!(region.len() >= BYTES, "{region:?}");
        });
    }

    #[test]
    #[serial]
    fn flags_set_every_setting_in_either_form() {
        let options = apply_io_overrides(args(&[
            "--recv-buffers",
            "4096",
            "--recv-buffer-len=16384",
            "--zero-copy-threshold",
            "0",
            "--file-table-slots=65536",
            "--fixed-buffers=1048576",
            "--busy-poll",
            "50",
            "--busy-poll-prefer=true",
            "--busy-poll-budget",
            "64",
            "--mptcp=auto",
        ]));
        assert_eq!(
            options,
            IoOptions {
                recv_buffers: NonZeroU16::new(4096),
                recv_buffer_len: NonZeroUsize::new(16_384),
                zero_copy_threshold: Some(0),
                file_table_slots: Some(65_536),
                fixed_buffers: Some(1_048_576),
                busy_poll: Some(BusyPoll {
                    timeout: BusyPollTimeout::from_micros(50).unwrap(),
                    prefer: true,
                    budget: NonZeroU16::new(64),
                }),
                mptcp: super::Mptcp::Auto,
            }
        );
        assert_eq!(
            options
                .recv_ring(NonZeroUsize::new(8).unwrap())
                .buffers()
                .get(),
            4096
        );
    }

    #[test]
    #[serial]
    fn a_change_to_the_shared_handles_reaches_every_clone() {
        let options = IoOptions::default();
        let driver = options.driver();
        let ring = options.recv_ring(NonZeroUsize::new(64).unwrap());
        let settings = super::IoSettings::new(driver.clone(), ring, None);
        settings.zero_copy().set_threshold(usize::MAX);
        settings.file_table().set_slots(0);
        let thread = settings.driver();
        assert_eq!(thread.zero_copy().threshold(), usize::MAX);
        assert_eq!(thread.file_table().slots(), 0);
        assert_eq!(driver.zero_copy().threshold(), usize::MAX);
    }

    #[test]
    #[serial]
    #[should_panic(expected = "invalid --recv-buffers `0`")]
    fn a_ring_of_no_buffers_stops_the_process() {
        let _ = apply_io_overrides(args(&["--recv-buffers", "0"]));
    }

    #[test]
    fn a_sized_ring_builds_a_runtime() {
        let options = IoOptions {
            recv_buffers: NonZeroU16::new(256),
            ..IoOptions::default()
        };
        let settings = super::IoSettings::new(
            options.driver(),
            options.recv_ring(NonZeroUsize::new(1).unwrap()),
            None,
        );
        let runtime = settings.runtime().expect("a runtime with a sized ring");
        runtime.block_on(async {
            let ring = settings
                .register_region()
                .await
                .expect("the serving thread registers its receive ring");
            assert_eq!(ring.recv_ring().buffers().get(), 256);
            assert!(ring.recv_ring().incremental());
            #[cfg(target_os = "linux")]
            assert!(ring.is_recv_ring_incremental().is_some());
        });
    }

    #[test]
    #[serial]
    #[should_panic(expected = "refine busy polling, which is off")]
    fn a_busy_poll_preference_without_busy_polling_stops_the_process() {
        let _ = apply_io_overrides(args(&["--busy-poll-prefer", "true"]));
    }

    #[test]
    #[serial]
    fn bare_mptcp_flag_and_env_override_work() {
        // SAFETY: the test is serial, so no other thread reads the environment meanwhile.
        unsafe { std::env::set_var("SKYZEN_MPTCP", "auto") };
        let from_env = apply_io_overrides(args(&[]));
        let from_bare_flag = apply_io_overrides(args(&["--mptcp", "--fixed-buffers", "0"]));
        let from_off_flag = apply_io_overrides(args(&["--mptcp", "off"]));
        // SAFETY: as above.
        unsafe { std::env::remove_var("SKYZEN_MPTCP") };
        assert_eq!(from_env.mptcp, super::Mptcp::Auto);
        assert_eq!(from_bare_flag.mptcp, super::Mptcp::On);
        assert_eq!(from_bare_flag.fixed_buffers, Some(0));
        assert_eq!(from_off_flag.mptcp, super::Mptcp::Off);
    }

    #[test]
    #[serial]
    #[should_panic(expected = "invalid --busy-poll `0`")]
    fn a_busy_poll_timeout_of_zero_stops_the_process() {
        let _ = apply_io_overrides(args(&["--busy-poll", "0"]));
    }

    /// The ring settings a serving thread's runtime was built with, read back by registering
    /// polling off, which hands back what the ring had.
    #[cfg(target_os = "linux")]
    fn ring_polling(busy_poll: Option<BusyPoll>) -> skyzen_core::busy_poll::NapiPolling {
        use std::os::fd::{AsRawFd, BorrowedFd};

        let options = IoOptions {
            busy_poll,
            ..IoOptions::default()
        };
        let settings = super::IoSettings::new(
            options.driver(),
            options.recv_ring(NonZeroUsize::new(1).unwrap()),
            options.busy_poll,
        );
        let runtime = settings.runtime().expect("a runtime");
        // SAFETY: `runtime` outlives the borrow of its ring's descriptor.
        let ring = unsafe { BorrowedFd::borrow_raw(runtime.as_raw_fd()) };
        skyzen_core::busy_poll::NapiPolling::default()
            .register(ring)
            .expect("the kernel has NAPI registration")
    }

    /// With busy polling on, a serving thread's ring is registered with its timeout and
    /// preference, which no capability guards at the ring.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_busy_polling_runtime_registers_its_ring() {
        let polling = ring_polling(Some(BusyPoll {
            timeout: BusyPollTimeout::from_micros(75).unwrap(),
            prefer: true,
            budget: None,
        }));
        assert_eq!(
            polling,
            skyzen_core::busy_poll::NapiPolling {
                timeout_micros: 75,
                prefer: true,
            }
        );
    }

    /// With busy polling off, the ring is left as `io_uring` creates it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_runtime_without_busy_polling_leaves_its_ring_alone() {
        assert_eq!(
            ring_polling(None),
            skyzen_core::busy_poll::NapiPolling::default()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn step_down_preserves_io_uring_across_older_kernels_and_falls_back_on_seccomp() {
        use super::{build_with_step_down, RingFlags};

        let deferred = RingFlags {
            single_issuer: true,
            defer_taskrun: true,
        };
        let single = RingFlags {
            single_issuer: true,
            defer_taskrun: false,
        };
        let plain = RingFlags {
            single_issuer: false,
            defer_taskrun: false,
        };

        let mut calls = Vec::new();
        assert_eq!(
            build_with_step_down(|flags| {
                calls.push(flags);
                Ok(flags)
            })
            .unwrap(),
            deferred
        );
        assert_eq!(calls, [deferred]);

        calls.clear();
        assert_eq!(
            build_with_step_down(|flags| {
                calls.push(flags);
                if flags.defer_taskrun {
                    Err(std::io::Error::from_raw_os_error(libc::EINVAL))
                } else {
                    Ok(flags)
                }
            })
            .unwrap(),
            single
        );
        assert_eq!(calls, [deferred, single]);

        calls.clear();
        assert_eq!(
            build_with_step_down(|flags| {
                calls.push(flags);
                if flags.single_issuer {
                    Err(std::io::Error::from_raw_os_error(libc::EINVAL))
                } else {
                    Ok(flags)
                }
            })
            .unwrap(),
            plain
        );
        assert_eq!(calls, [deferred, single, plain]);

        calls.clear();
        assert_eq!(
            build_with_step_down(|flags| {
                calls.push(flags);
                if flags.single_issuer {
                    Err(std::io::Error::from_raw_os_error(libc::EPERM))
                } else {
                    Ok(flags)
                }
            })
            .unwrap(),
            plain
        );
        assert_eq!(calls, [deferred, plain]);
    }

    /// A `SINGLE_ISSUER` ring rejects registrations from any thread other than its creator with
    /// `EEXIST` (`io_uring/register.c`), while the creating thread reaches the opcode itself
    /// (`ENXIO` when no buffers are registered).
    #[cfg(target_os = "linux")]
    #[test]
    fn a_serving_runtime_enables_single_issuer_on_its_ring() {
        use std::os::fd::AsRawFd as _;

        // `IORING_UNREGISTER_BUFFERS` in `include/uapi/linux/io_uring.h`.
        const IORING_UNREGISTER_BUFFERS: libc::c_uint = 1;

        fn unregister_buffers_errno(fd: libc::c_int) -> Option<i32> {
            // SAFETY: `IORING_UNREGISTER_BUFFERS` takes a null `arg` and `nr_args = 0` and
            // mutates nothing when no buffers are registered on `fd`.
            let rc = unsafe {
                libc::syscall(
                    libc::SYS_io_uring_register,
                    fd,
                    IORING_UNREGISTER_BUFFERS,
                    core::ptr::null::<libc::c_void>(),
                    0_u32,
                )
            };
            (rc < 0).then(|| std::io::Error::last_os_error().raw_os_error().unwrap())
        }

        let options = IoOptions::default();
        let settings =
            super::IoSettings::new(options.driver(), options.recv_ring(NonZeroUsize::MIN), None);
        let runtime = settings.runtime().expect("a runtime");
        assert_eq!(runtime.driver_type(), compio::driver::DriverType::IoUring);

        let fd = runtime.as_raw_fd();
        assert_eq!(unregister_buffers_errno(fd), Some(libc::ENXIO));
        let other_thread = std::thread::scope(|s| s.spawn(|| unregister_buffers_errno(fd)).join())
            .expect("probe thread");
        assert_eq!(other_thread, Some(libc::EEXIST));
    }

    /// Under `DEFER_TASKRUN` + `TASKRUN_FLAG`, a cross-thread waker (`need_wait = false`) still
    /// flushes pending socket completions instead of starving them behind non-`GETEVENTS` submits.
    #[cfg(target_os = "linux")]
    #[test]
    fn cross_thread_wakeups_do_not_starve_deferred_socket_completions() {
        use std::io::Write as _;

        use http_kit_io::{FromStd as _, Listener as _, Read as _};

        let options = IoOptions::default();
        let settings = super::IoSettings::new(
            options.driver(),
            options.recv_ring(NonZeroUsize::new(8).unwrap()),
            None,
        );
        let runtime = settings.runtime().expect("a runtime");
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = std_listener.local_addr().expect("addr");
        let (tx, rx) = async_channel::bounded::<&'static str>(4);

        let client = std::thread::spawn(move || {
            let mut stream = std::net::TcpStream::connect(addr).expect("connect");
            for _ in 0..4 {
                tx.send_blocking("wake").expect("wake");
            }
            stream.write_all(b"pong").expect("write");
        });

        runtime.block_on(async {
            let io = http_kit_io::compio::Compio::default();
            let listener = io.tcp_listener(std_listener).expect("listener");
            let (accepted, first_wake) =
                futures_util::future::join(listener.accept(), rx.recv()).await;
            let (mut stream, _) = accepted.expect("accept");
            assert_eq!(first_wake.unwrap(), "wake");
            let http_kit_io::BufResult(res, buf) = stream.read(vec![0_u8; 4]).await;
            assert_eq!(res.expect("read"), 4);
            assert_eq!(&buf, b"pong");
        });
        client.join().expect("client thread");
    }
}
