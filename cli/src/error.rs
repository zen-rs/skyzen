//! Structured error type and context helpers for the Skyzen CLI.

use std::fmt;

/// A boxed, thread-safe dynamic error for external SDKs whose error types are generic or
/// unnameable across crate boundaries.
pub type BoxError = Box<dyn std::error::Error + Send + Sync + 'static>;

/// Convenience result alias for the Skyzen CLI.
pub type Result<T, E = CliError> = std::result::Result<T, E>;

/// Every error the Skyzen CLI can produce.
#[derive(Debug, thiserror::Error)]
pub enum CliError {
    /// An I/O operation failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),

    /// `Skyzen.toml` could not be read, interpolated, or parsed.
    #[error(transparent)]
    Manifest(#[from] skyzen_manifest::ManifestError),

    /// An environment variable lookup or interpolation failed.
    #[error(transparent)]
    Interpolate(#[from] skyzen_manifest::InterpolateError),

    /// A migrations directory or migration file was invalid.
    #[error(transparent)]
    Migrations(#[from] skyzen_manifest::migrations::MigrationsError),

    /// A database connection or migration operation failed.
    #[error(transparent)]
    Db(#[from] skyzen_services::DbError),

    /// A `.env` file could not be read or parsed.
    #[error(transparent)]
    Dotenv(#[from] dotenvy::Error),

    /// An Askama template failed to render.
    #[error(transparent)]
    Template(#[from] askama::Error),

    /// JSON serialization or deserialization failed.
    #[error(transparent)]
    Json(#[from] serde_json::Error),

    /// TOML serialization failed.
    #[error(transparent)]
    TomlSerialize(#[from] toml::ser::Error),

    /// Editing `Skyzen.toml` failed to parse the document.
    #[error(transparent)]
    TomlEdit(#[from] toml_edit::TomlError),

    /// A regular expression failed to compile.
    #[error(transparent)]
    Regex(#[from] regex::Error),

    /// Formatting into an in-memory buffer failed.
    #[error(transparent)]
    Format(#[from] fmt::Error),

    /// Installing the Ctrl+C signal handler failed.
    #[error(transparent)]
    Ctrlc(#[from] ctrlc::Error),

    /// The file watcher failed.
    #[error(transparent)]
    Watch(#[from] notify_debouncer_full::notify::Error),

    /// Building or walking an ignore matcher failed.
    #[error(transparent)]
    Ignore(#[from] ignore::Error),

    /// An HTTP client request failed.
    #[error(transparent)]
    Http(#[from] zenwave::Error),

    /// Reading an HTTP response body failed.
    #[error(transparent)]
    HttpBody(#[from] zenwave::BodyError),

    /// `wasm-opt` failed to optimize a WebAssembly module.
    #[error(transparent)]
    WasmOpt(#[from] wasm_opt::OptimizationError),

    /// `wasm-bindgen` failed to generate JavaScript glue.
    #[error(transparent)]
    WasmBindgen(BoxError),

    /// An AWS Lambda SDK call or waiter failed.
    #[error(transparent)]
    Aws(BoxError),

    /// Parsing an integer from a Linux sysctl/procfs value failed.
    #[cfg(target_os = "linux")]
    #[error(transparent)]
    ParseInt(#[from] std::num::ParseIntError),

    /// A Linux system call failed.
    #[cfg(target_os = "linux")]
    #[error(transparent)]
    Errno(#[from] nix::errno::Errno),

    /// An `ethtool` netlink query failed.
    #[cfg(target_os = "linux")]
    #[error(transparent)]
    Ethtool(#[from] ethtool::EthtoolError),

    /// A generic netlink request failed.
    #[cfg(target_os = "linux")]
    #[error(transparent)]
    Netlink(BoxError),

    /// Decoding a netlink message failed.
    #[cfg(target_os = "linux")]
    #[error(transparent)]
    NetlinkDecode(#[from] netlink_packet_core::DecodeError),

    /// A validation, configuration, or command execution failure.
    #[error("{0}")]
    Message(String),

    /// Additional context attached around an inner error.
    #[error("{message}")]
    Context {
        /// Human-readable description of the operation that failed.
        message: String,
        /// The underlying error.
        #[source]
        source: Box<Self>,
    },
}

impl CliError {
    /// Format this error together with its full source chain (`outer: inner: ...`).
    #[must_use]
    pub fn chain(&self) -> ErrorChain<'_> {
        ErrorChain(self)
    }

    /// Construct a plain message error.
    #[must_use]
    pub fn message(message: impl Into<String>) -> Self {
        Self::Message(message.into())
    }

    /// Wrap this error with additional context.
    #[must_use]
    pub fn context(self, message: impl fmt::Display) -> Self {
        Self::Context {
            message: message.to_string(),
            source: Box::new(self),
        }
    }

    /// Wrap a `wasm-bindgen` error.
    #[must_use]
    pub fn wasm_bindgen(error: impl Into<BoxError>) -> Self {
        Self::WasmBindgen(error.into())
    }

    /// Wrap an AWS SDK error or waiter failure.
    #[must_use]
    pub fn aws(error: impl Into<BoxError>) -> Self {
        Self::Aws(error.into())
    }

    /// Wrap a generic netlink error.
    #[cfg(target_os = "linux")]
    #[must_use]
    pub fn netlink(error: impl Into<BoxError>) -> Self {
        Self::Netlink(error.into())
    }
}

/// Renders an error followed by every entry in its [`std::error::Error::source`] chain,
/// separated by `: `.
#[derive(Debug, Clone, Copy)]
pub struct ErrorChain<'a>(&'a dyn std::error::Error);

impl fmt::Display for ErrorChain<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)?;
        let mut current = self.0.source();
        while let Some(source) = current {
            write!(f, ": {source}")?;
            current = source.source();
        }
        Ok(())
    }
}

/// Extension methods for attaching human-readable context to results and options.
pub trait ResultExt<T> {
    /// Wrap the error (or convert `None`) with a static context message.
    ///
    /// # Errors
    ///
    /// Returns [`CliError::Context`] when called on `Err`, or [`CliError::Message`] when called
    /// on `None`.
    fn context<C>(self, message: C) -> Result<T>
    where
        C: fmt::Display;

    /// Wrap the error (or convert `None`) with a lazily constructed context message.
    ///
    /// # Errors
    ///
    /// Returns [`CliError::Context`] when called on `Err`, or [`CliError::Message`] when called
    /// on `None`.
    fn with_context<C, F>(self, f: F) -> Result<T>
    where
        C: fmt::Display,
        F: FnOnce() -> C;
}

impl<T, E> ResultExt<T> for std::result::Result<T, E>
where
    E: Into<CliError>,
{
    fn context<C>(self, message: C) -> Result<T>
    where
        C: fmt::Display,
    {
        self.map_err(|error| error.into().context(message))
    }

    fn with_context<C, F>(self, f: F) -> Result<T>
    where
        C: fmt::Display,
        F: FnOnce() -> C,
    {
        self.map_err(|error| error.into().context(f()))
    }
}

impl<T> ResultExt<T> for Option<T> {
    fn context<C>(self, message: C) -> Result<T>
    where
        C: fmt::Display,
    {
        self.ok_or_else(|| CliError::message(message.to_string()))
    }

    fn with_context<C, F>(self, f: F) -> Result<T>
    where
        C: fmt::Display,
        F: FnOnce() -> C,
    {
        self.ok_or_else(|| CliError::message(f().to_string()))
    }
}

/// Return early with a formatted [`CliError::Message`].
macro_rules! bail {
    ($($arg:tt)*) => {
        return Err($crate::error::CliError::message(format!($($arg)*)))
    };
}

/// Return early with a formatted [`CliError::Message`] unless `$cond` holds.
macro_rules! ensure {
    ($cond:expr, $($arg:tt)*) => {
        if !$cond {
            return Err($crate::error::CliError::message(format!($($arg)*)));
        }
    };
}

pub(crate) use {bail, ensure};

#[cfg(test)]
mod tests {
    use super::{CliError, Result, ResultExt as _};
    use std::io;

    #[test]
    fn context_preserves_display_and_full_source_chain() {
        let io_err = io::Error::new(io::ErrorKind::NotFound, "missing file");
        let err = Err::<(), _>(io_err)
            .context("failed to read config")
            .with_context(|| "could not start")
            .unwrap_err();

        assert_eq!(err.to_string(), "could not start");
        assert_eq!(
            err.chain().to_string(),
            "could not start: failed to read config: missing file"
        );
    }

    #[test]
    fn option_context_produces_message_error() {
        let err = None::<u32>.context("missing value").unwrap_err();
        assert_eq!(err.to_string(), "missing value");
        assert_eq!(err.chain().to_string(), "missing value");

        let lazy = None::<u32>
            .with_context(|| format!("missing key `{}`", "PORT"))
            .unwrap_err();
        assert_eq!(lazy.to_string(), "missing key `PORT`");
    }

    #[test]
    fn bail_and_ensure_format_messages() {
        fn do_bail(name: &str) -> Result<()> {
            bail!("bad `{name}`");
        }
        fn do_ensure(ok: bool) -> Result<()> {
            ensure!(ok, "condition failed: {}", 42);
            Ok(())
        }

        assert_eq!(do_bail("foo").unwrap_err().to_string(), "bad `foo`");
        assert!(do_ensure(true).is_ok());
        assert_eq!(
            do_ensure(false).unwrap_err().to_string(),
            "condition failed: 42"
        );
        assert_eq!(CliError::message("plain").chain().to_string(), "plain");
    }
}
