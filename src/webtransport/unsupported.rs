//! Compile-time stubs for `wasm32` targets where edge hosts do not expose
//! WebTransport server APIs.
//!
//! `WebTransportUpgrade::extract` returns
//! `WebTransportUpgradeError::UpgradeUnavailable` (`501 Not Implemented`), so
//! none of these types can be constructed at runtime; their signatures match
//! `http-kit-h3`'s native session and stream types so portable routers compile
//! unchanged on `wasm32`.

#![allow(clippy::unused_async, clippy::missing_const_for_fn)]

use core::{
    convert::Infallible,
    fmt,
    pin::Pin,
    task::{Context, Poll},
};
use std::io;

use bytes::Bytes;
use futures_util::{AsyncRead, AsyncWrite};
use http_kit::{utils::ByteStr, wt::CloseInfo};

/// Error type mirroring native `http_kit_h3::WtError`.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum WebTransportError {
    /// The host target does not support WebTransport servers.
    Unsupported,
    /// Session closed.
    Closed(CloseInfo),
}

impl fmt::Display for WebTransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported => f.write_str("WebTransport is not supported on this target"),
            Self::Closed(info) => {
                write!(
                    f,
                    "WebTransport session closed (code {}: {})",
                    info.code, info.reason
                )
            }
        }
    }
}

impl std::error::Error for WebTransportError {}

/// Unconstructible WebTransport session placeholder for `wasm32` builds.
pub struct WebTransportSession(Infallible);

impl Clone for WebTransportSession {
    fn clone(&self) -> Self {
        match self.0 {}
    }
}

impl fmt::Debug for WebTransportSession {
    fn fmt(&self, _f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {}
    }
}

impl WebTransportSession {
    /// Underlying HTTP/3 request stream ID.
    #[must_use]
    pub const fn session_id(&self) -> u64 {
        match self.0 {}
    }

    /// Open a bidirectional stream.
    ///
    /// # Errors
    ///
    /// Always unreachable on `wasm32`.
    pub async fn open_bi(&self) -> Result<(SendStream, RecvStream), WebTransportError> {
        match self.0 {}
    }

    /// Accept a peer-initiated bidirectional stream.
    ///
    /// # Errors
    ///
    /// Always unreachable on `wasm32`.
    pub async fn accept_bi(&self) -> Result<(SendStream, RecvStream), WebTransportError> {
        match self.0 {}
    }

    /// Open a unidirectional send stream.
    ///
    /// # Errors
    ///
    /// Always unreachable on `wasm32`.
    pub async fn open_uni(&self) -> Result<SendStream, WebTransportError> {
        match self.0 {}
    }

    /// Accept a peer-initiated unidirectional receive stream.
    ///
    /// # Errors
    ///
    /// Always unreachable on `wasm32`.
    pub async fn accept_uni(&self) -> Result<RecvStream, WebTransportError> {
        match self.0 {}
    }

    /// Send an unreliable datagram.
    ///
    /// # Errors
    ///
    /// Always unreachable on `wasm32`.
    pub async fn send_datagram(&self, _payload: Bytes) -> Result<(), WebTransportError> {
        match self.0 {}
    }

    /// Receive an unreliable datagram.
    ///
    /// # Errors
    ///
    /// Always unreachable on `wasm32`.
    pub async fn recv_datagram(&self) -> Result<Bytes, WebTransportError> {
        match self.0 {}
    }

    /// Current maximum datagram payload size.
    #[must_use]
    pub const fn max_datagram_size(&self) -> Option<usize> {
        match self.0 {}
    }

    /// Close the session with `code` and `reason`.
    pub fn close(&self, _code: u32, _reason: impl Into<ByteStr>) {
        match self.0 {}
    }

    /// Wait for the session to close.
    pub async fn closed(&self) -> CloseInfo {
        match self.0 {}
    }
}

/// Unconstructible WebTransport send stream placeholder for `wasm32` builds.
pub struct SendStream(Infallible);

impl fmt::Debug for SendStream {
    fn fmt(&self, _f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {}
    }
}

impl SendStream {
    /// Underlying stream ID.
    #[must_use]
    pub const fn id(&self) -> u64 {
        match self.0 {}
    }

    /// Write a chunk of bytes.
    ///
    /// # Errors
    ///
    /// Always unreachable on `wasm32`.
    pub async fn write_chunk(&mut self, _data: Bytes) -> Result<(), WebTransportError> {
        match self.0 {}
    }

    /// Finish the stream cleanly.
    ///
    /// # Errors
    ///
    /// Always unreachable on `wasm32`.
    pub async fn finish(&mut self) -> Result<(), WebTransportError> {
        match self.0 {}
    }

    /// Reset the stream with `code`.
    pub fn reset(&mut self, _code: u32) {
        match self.0 {}
    }
}

impl AsyncWrite for SendStream {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        _buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.0 {}
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.0 {}
    }

    fn poll_close(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.0 {}
    }
}

/// Unconstructible WebTransport receive stream placeholder for `wasm32` builds.
pub struct RecvStream(Infallible);

impl fmt::Debug for RecvStream {
    fn fmt(&self, _f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {}
    }
}

impl RecvStream {
    /// Underlying stream ID.
    #[must_use]
    pub const fn id(&self) -> u64 {
        match self.0 {}
    }

    /// Read up to `max_len` bytes.
    ///
    /// # Errors
    ///
    /// Always unreachable on `wasm32`.
    pub async fn read_chunk(
        &mut self,
        _max_len: usize,
    ) -> Result<Option<Bytes>, WebTransportError> {
        match self.0 {}
    }

    /// Stop receiving with `code`.
    pub fn stop(&mut self, _code: u32) {
        match self.0 {}
    }
}

impl AsyncRead for RecvStream {
    fn poll_read(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        _buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        match self.0 {}
    }
}
