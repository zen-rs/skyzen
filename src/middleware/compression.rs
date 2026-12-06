//! Response compression middleware.
//!
//! This middleware inspects the `Accept-Encoding` header and compresses responses using
//! `zstd`, `br`, `gzip`, or `deflate` when the client signals support for those algorithms.
//! Compression is automatically skipped for responses that are already encoded, carry
//! `206 Partial Content` (whose `Content-Range` offsets belong to the selected representation),
//! are smaller than the configured minimum size, use an incompressible content type (including
//! `text/event-stream`), or — for known-length responses — when the negotiated encoding would not
//! improve the payload size. Every response eligible for encoding negotiation carries
//! `Vary: Accept-Encoding`, including the uncompressed (`identity`) path, so shared caches key
//! representations by `Accept-Encoding`. Streaming responses of unknown length are compressed
//! frame-by-frame and flushed after each chunk.

use std::{
    cmp::Ordering,
    io::{self, Write},
    mem,
    pin::Pin,
    task::{Context, Poll},
};

use flate2::{
    write::{GzEncoder, ZlibEncoder},
    Compression as FlateCompression,
};
use futures_core::Stream;
use http::{
    header::{CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, TRANSFER_ENCODING, VARY},
    HeaderMap, HeaderValue, Method, StatusCode,
};
use http_kit::{http_error, utils::Bytes, Body, DataStream, Request, Response};
use skyzen_core::{
    middleware::{Middleware, Next},
    Error,
};
use smallvec::SmallVec;

use crate::utils::accept_encoding::{AcceptEncoding, Preference};

type EncodingList = SmallVec<[CompressionEncoding; 4]>;

http_error!(
    /// Compression middleware encountered an unexpected error.
    pub CompressionError,
    StatusCode::INTERNAL_SERVER_ERROR,
    "Compression middleware failed"
);

/// Middleware that conditionally compresses outgoing responses.
#[derive(Debug, Clone, Default)]
pub struct CompressionMiddleware {
    config: CompressionConfig,
}

impl CompressionMiddleware {
    /// Creates a new middleware that negotiates `gzip` or `deflate` encoding with a 512 byte
    /// default threshold.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Updates the minimum response size that qualifies for compression.
    #[must_use]
    pub const fn minimum_size(mut self, minimum_size: usize) -> Self {
        self.config.minimum_size = minimum_size;
        self
    }

    /// Replaces the list of supported encodings. Defaults are restored if the iterator is empty.
    #[must_use]
    pub fn encodings(mut self, encodings: impl IntoIterator<Item = CompressionEncoding>) -> Self {
        self.config.encodings.clear();
        self.config.encodings.extend(encodings);
        if self.config.encodings.is_empty() {
            self.config.encodings = default_encodings();
        }
        self
    }

    /// Sets the compression level that will be used by the selected encoder.
    #[must_use]
    pub const fn level(mut self, level: CompressionLevel) -> Self {
        self.config.level = level;
        self
    }

    fn negotiate_encoding(&self, request: &Request) -> Option<CompressionEncoding> {
        let accept = AcceptEncoding::from_headers(request.headers());
        let mut best: Option<Candidate> = None;
        for (idx, encoding) in self.config.encodings.iter().enumerate() {
            let Some(Preference { quality, position }) = accept.preference(encoding.tokens())
            else {
                continue;
            };
            consider_candidate(
                &mut best,
                Candidate {
                    encoding: *encoding,
                    quality,
                    position,
                    supported_order: idx,
                },
            );
        }
        best.map(|candidate| candidate.encoding)
    }

    fn is_response_eligible(&self, request: &Request, response: &Response) -> bool {
        if matches!(request.method(), &Method::HEAD) {
            return false;
        }

        let status = response.status();
        let code = status.as_u16();
        // Skip 1xx, bodyless statuses, and 206 Partial Content: a 206 carries a byte slice whose
        // `Content-Range` offsets and total length refer to the already-selected representation,
        // so compressing that slice dynamically would invalidate both framing and reassembly.
        if code < 200 || matches!(code, 204 | 205 | 206 | 304) {
            return false;
        }

        if response.headers().contains_key(CONTENT_ENCODING) {
            return false;
        }

        if !is_compressible_content_type(response.headers()) {
            return false;
        }

        if matches!(response.body().is_empty(), Some(true)) {
            return false;
        }

        response
            .body()
            .len()
            .is_none_or(|len| len >= self.config.minimum_size)
    }

    async fn compress_response(
        &self,
        response: &mut Response,
        encoding: CompressionEncoding,
    ) -> Result<(), CompressionError> {
        if response.body().len().is_none() {
            return self.compress_streaming_response(response, encoding);
        }

        let body = mem::take(response.body_mut());
        let original = body
            .into_bytes()
            .await
            .map_err(|_| CompressionError::new())?;

        let compressed = encoding
            .compress(original.as_ref(), self.config.level)
            .map_err(|_| CompressionError::new())?;

        if compressed.len() >= original.len() {
            set_content_length(response, original.len());
            *response.body_mut() = Body::from_bytes(original);
            return Ok(());
        }

        set_content_length(response, compressed.len());
        *response.body_mut() = Body::from_bytes(compressed);
        response
            .headers_mut()
            .insert(CONTENT_ENCODING, encoding.header_value());
        Ok(())
    }

    fn compress_streaming_response(
        &self,
        response: &mut Response,
        encoding: CompressionEncoding,
    ) -> Result<(), CompressionError> {
        let body = mem::take(response.body_mut());
        let stream = CompressStream::new(body, encoding, self.config.level)
            .map_err(|_| CompressionError::new())?;
        response.headers_mut().remove(CONTENT_LENGTH);
        response.headers_mut().remove(TRANSFER_ENCODING);
        response
            .headers_mut()
            .insert(CONTENT_ENCODING, encoding.header_value());
        *response.body_mut() = Body::from_stream(stream);
        Ok(())
    }
}

impl Middleware for CompressionMiddleware {
    async fn handle(&self, request: &mut Request, next: Next<'_>) -> Result<Response, Error> {
        let mut response = next.run(request).await?;

        if self.is_response_eligible(request, &response) {
            ensure_vary_accept_encoding(response.headers_mut());
            if let Some(encoding) = self.negotiate_encoding(request) {
                self.compress_response(&mut response, encoding).await?;
            }
        }

        Ok(response)
    }
}

#[derive(Debug, Clone)]
struct CompressionConfig {
    minimum_size: usize,
    encodings: EncodingList,
    level: CompressionLevel,
}

impl Default for CompressionConfig {
    fn default() -> Self {
        Self {
            minimum_size: 512,
            encodings: default_encodings(),
            level: CompressionLevel::default(),
        }
    }
}

fn default_encodings() -> EncodingList {
    let mut encodings = EncodingList::new();
    #[cfg(all(feature = "compress-zstd", not(target_arch = "wasm32")))]
    encodings.push(CompressionEncoding::Zstd);
    #[cfg(feature = "compress-br")]
    encodings.push(CompressionEncoding::Brotli);
    encodings.push(CompressionEncoding::Gzip);
    encodings.push(CompressionEncoding::Deflate);
    encodings
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Candidate {
    encoding: CompressionEncoding,
    quality: f32,
    position: usize,
    supported_order: usize,
}

/// Pragmatic skip list of content types that are already compressed.
fn is_compressible_content_type(headers: &HeaderMap) -> bool {
    const PRE_COMPRESSED: &[&str] = &[
        "application/zip",
        "application/gzip",
        "application/x-gzip",
        "application/x-zip-compressed",
        "application/zstd",
        "application/br",
        "application/pdf",
        "application/x-7z-compressed",
        "application/x-rar-compressed",
        "application/x-bzip2",
        "application/x-xz",
    ];

    let Some(value) = headers.get(CONTENT_TYPE) else {
        return true;
    };
    let Ok(raw) = value.to_str() else {
        return true;
    };
    let mime = raw.split(';').next().unwrap_or_default().trim();

    if mime.eq_ignore_ascii_case("text/event-stream") {
        return false;
    }

    // SVG is XML text and benefits from compression, unlike raster formats.
    if mime.eq_ignore_ascii_case("image/svg+xml") {
        return true;
    }

    let bytes = mime.as_bytes();
    let has_prefix = |prefix: &[u8]| {
        bytes.len() >= prefix.len() && bytes[..prefix.len()].eq_ignore_ascii_case(prefix)
    };
    if has_prefix(b"image/") || has_prefix(b"video/") || has_prefix(b"audio/") {
        return false;
    }

    !PRE_COMPRESSED
        .iter()
        .any(|candidate| mime.eq_ignore_ascii_case(candidate))
}

fn consider_candidate(best: &mut Option<Candidate>, candidate: Candidate) {
    let should_replace = match best {
        None => true,
        Some(existing) => match candidate.quality.partial_cmp(&existing.quality) {
            Some(Ordering::Greater) => true,
            Some(Ordering::Equal) => {
                if candidate.position == existing.position {
                    candidate.supported_order < existing.supported_order
                } else {
                    candidate.position < existing.position
                }
            }
            Some(Ordering::Less) | None => false,
        },
    };

    if should_replace {
        *best = Some(candidate);
    }
}

fn set_content_length(response: &mut Response, len: usize) {
    response
        .headers_mut()
        .insert(CONTENT_LENGTH, HeaderValue::from(len));
    response.headers_mut().remove(TRANSFER_ENCODING);
}

fn ensure_vary_accept_encoding(headers: &mut HeaderMap) {
    if headers.get_all(VARY).iter().any(|value| {
        value.to_str().is_ok_and(|existing| {
            existing.split(',').any(|segment| {
                let token = segment.trim();
                token == "*" || token.eq_ignore_ascii_case("accept-encoding")
            })
        })
    }) {
        return;
    }

    match headers.get_mut(VARY) {
        Some(value) => {
            if let Ok(existing) = value.to_str() {
                let mut combined = existing.trim().to_owned();
                if !combined.is_empty() {
                    combined.push_str(", ");
                }
                combined.push_str("Accept-Encoding");
                if let Ok(updated) = HeaderValue::from_str(&combined) {
                    *value = updated;
                }
                return;
            }

            *value = HeaderValue::from_static("Accept-Encoding");
        }
        None => {
            headers.insert(VARY, HeaderValue::from_static("Accept-Encoding"));
        }
    }
}

/// Compression algorithms supported by [`CompressionMiddleware`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompressionEncoding {
    /// Gzip encoding.
    Gzip,
    /// Deflate (zlib) encoding.
    Deflate,
    /// Brotli (`br`) encoding, behind `compress-br`.
    #[cfg(feature = "compress-br")]
    Brotli,
    /// Zstandard (`zstd`) encoding, behind `compress-zstd` (native targets only).
    #[cfg(all(feature = "compress-zstd", not(target_arch = "wasm32")))]
    Zstd,
}

impl CompressionEncoding {
    /// The `Accept-Encoding` tokens that name this coding; `x-gzip` is gzip's registered alias.
    const fn tokens(self) -> &'static [&'static str] {
        match self {
            Self::Gzip => &["gzip", "x-gzip"],
            Self::Deflate => &["deflate"],
            #[cfg(feature = "compress-br")]
            Self::Brotli => &["br"],
            #[cfg(all(feature = "compress-zstd", not(target_arch = "wasm32")))]
            Self::Zstd => &["zstd"],
        }
    }

    const fn header_value(self) -> HeaderValue {
        match self {
            Self::Gzip => HeaderValue::from_static("gzip"),
            Self::Deflate => HeaderValue::from_static("deflate"),
            #[cfg(feature = "compress-br")]
            Self::Brotli => HeaderValue::from_static("br"),
            #[cfg(all(feature = "compress-zstd", not(target_arch = "wasm32")))]
            Self::Zstd => HeaderValue::from_static("zstd"),
        }
    }

    fn compress(self, body: &[u8], level: CompressionLevel) -> io::Result<Vec<u8>> {
        match self {
            Self::Gzip => {
                let mut encoder = GzEncoder::new(Vec::new(), level.into_impl());
                encoder.write_all(body)?;
                encoder.finish()
            }
            Self::Deflate => {
                let mut encoder = ZlibEncoder::new(Vec::new(), level.into_impl());
                encoder.write_all(body)?;
                encoder.finish()
            }
            #[cfg(feature = "compress-br")]
            Self::Brotli => {
                let mut encoder =
                    brotli::CompressorWriter::new(Vec::new(), 4096, level.brotli_quality(), 22);
                encoder.write_all(body)?;
                encoder.flush()?;
                Ok(encoder.into_inner())
            }
            #[cfg(all(feature = "compress-zstd", not(target_arch = "wasm32")))]
            Self::Zstd => {
                let mut encoder =
                    zstd::stream::write::Encoder::new(Vec::new(), level.zstd_level())?;
                encoder.write_all(body)?;
                encoder.finish()
            }
        }
    }
}

/// Compression strength used by [`CompressionMiddleware`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CompressionLevel {
    /// Fast compression optimized for latency.
    Fast,
    /// Best compression ratio with a possible CPU trade-off.
    Best,
    /// Custom compression level (0-9 for zlib/gzip, 0-11 for brotli, 0-22 for zstd).
    Precise(u32),
    /// Uses the encoder's default level.
    #[default]
    Default,
}

impl CompressionLevel {
    fn into_impl(self) -> FlateCompression {
        match self {
            Self::Fast => FlateCompression::fast(),
            Self::Best => FlateCompression::best(),
            Self::Default => FlateCompression::default(),
            Self::Precise(level) => FlateCompression::new(level.min(9)),
        }
    }

    #[cfg(feature = "compress-br")]
    fn brotli_quality(self) -> u32 {
        match self {
            Self::Fast => 1,
            Self::Default => 5,
            Self::Best => 9,
            Self::Precise(level) => level.min(11),
        }
    }

    #[cfg(all(feature = "compress-zstd", not(target_arch = "wasm32")))]
    fn zstd_level(self) -> i32 {
        match self {
            Self::Fast => 1,
            Self::Default => 3,
            Self::Best => 9,
            Self::Precise(level) => i32::try_from(level.min(22)).unwrap_or(22),
        }
    }
}

enum StreamEncoder {
    Gzip(GzEncoder<Vec<u8>>),
    Deflate(ZlibEncoder<Vec<u8>>),
    #[cfg(feature = "compress-br")]
    Brotli(Box<brotli::CompressorWriter<Vec<u8>>>),
    #[cfg(all(feature = "compress-zstd", not(target_arch = "wasm32")))]
    Zstd(zstd::stream::write::Encoder<'static, Vec<u8>>),
}

impl StreamEncoder {
    #[allow(clippy::unnecessary_wraps)]
    fn new(encoding: CompressionEncoding, level: CompressionLevel) -> io::Result<Self> {
        Ok(match encoding {
            CompressionEncoding::Gzip => Self::Gzip(GzEncoder::new(Vec::new(), level.into_impl())),
            CompressionEncoding::Deflate => {
                Self::Deflate(ZlibEncoder::new(Vec::new(), level.into_impl()))
            }
            #[cfg(feature = "compress-br")]
            CompressionEncoding::Brotli => Self::Brotli(Box::new(brotli::CompressorWriter::new(
                Vec::new(),
                4096,
                level.brotli_quality(),
                22,
            ))),
            #[cfg(all(feature = "compress-zstd", not(target_arch = "wasm32")))]
            CompressionEncoding::Zstd => Self::Zstd(zstd::stream::write::Encoder::new(
                Vec::new(),
                level.zstd_level(),
            )?),
        })
    }

    fn write_and_flush(&mut self, chunk: &[u8]) -> io::Result<Bytes> {
        let buf = match self {
            Self::Gzip(encoder) => {
                encoder.write_all(chunk)?;
                encoder.flush()?;
                encoder.get_mut()
            }
            Self::Deflate(encoder) => {
                encoder.write_all(chunk)?;
                encoder.flush()?;
                encoder.get_mut()
            }
            #[cfg(feature = "compress-br")]
            Self::Brotli(encoder) => {
                encoder.write_all(chunk)?;
                encoder.flush()?;
                encoder.get_mut()
            }
            #[cfg(all(feature = "compress-zstd", not(target_arch = "wasm32")))]
            Self::Zstd(encoder) => {
                encoder.write_all(chunk)?;
                encoder.flush()?;
                encoder.get_mut()
            }
        };
        Ok(Bytes::from(mem::take(buf)))
    }

    fn finish(self) -> io::Result<Bytes> {
        let buf = match self {
            Self::Gzip(encoder) => encoder.finish()?,
            Self::Deflate(encoder) => encoder.finish()?,
            #[cfg(feature = "compress-br")]
            Self::Brotli(mut encoder) => {
                encoder.flush()?;
                encoder.into_inner()
            }
            #[cfg(all(feature = "compress-zstd", not(target_arch = "wasm32")))]
            Self::Zstd(encoder) => encoder.finish()?,
        };
        Ok(Bytes::from(buf))
    }
}

struct CompressStream {
    stream: DataStream,
    encoder: Option<StreamEncoder>,
    finished: bool,
}

impl CompressStream {
    fn new(body: Body, encoding: CompressionEncoding, level: CompressionLevel) -> io::Result<Self> {
        Ok(Self {
            stream: body.into_data_stream(),
            encoder: Some(StreamEncoder::new(encoding, level)?),
            finished: false,
        })
    }
}

impl Stream for CompressStream {
    type Item = Result<Bytes, io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            if self.finished {
                return Poll::Ready(None);
            }

            match Pin::new(&mut self.stream).poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Ok(chunk))) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    let Some(encoder) = self.encoder.as_mut() else {
                        self.finished = true;
                        return Poll::Ready(None);
                    };
                    match encoder.write_and_flush(&chunk) {
                        Ok(out) => {
                            if !out.is_empty() {
                                return Poll::Ready(Some(Ok(out)));
                            }
                        }
                        Err(err) => {
                            self.finished = true;
                            self.encoder = None;
                            return Poll::Ready(Some(Err(err)));
                        }
                    }
                }
                Poll::Ready(Some(Err(err))) => {
                    self.finished = true;
                    self.encoder = None;
                    return Poll::Ready(Some(Err(io::Error::other(err))));
                }
                Poll::Ready(None) => {
                    self.finished = true;
                    let Some(encoder) = self.encoder.take() else {
                        return Poll::Ready(None);
                    };
                    return match encoder.finish() {
                        Ok(out) if out.is_empty() => Poll::Ready(None),
                        Ok(out) => Poll::Ready(Some(Ok(out))),
                        Err(err) => Poll::Ready(Some(Err(err))),
                    };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::middleware::apply;
    use core::future::{ready, Future};
    use flate2::read::{GzDecoder, ZlibDecoder};
    use http::{
        header::{ACCEPT_ENCODING, CONTENT_ENCODING},
        HeaderValue,
    };
    use http_kit::Endpoint;
    use std::{convert::Infallible, io::Read};

    #[derive(Clone)]
    struct StaticEndpoint {
        payload: String,
        vary: Option<HeaderValue>,
    }

    impl StaticEndpoint {
        fn new(payload: &str) -> Self {
            Self {
                payload: payload.to_owned(),
                vary: None,
            }
        }

        fn with_vary(mut self, value: HeaderValue) -> Self {
            self.vary = Some(value);
            self
        }

        fn response_body(&self) -> Body {
            Body::from_bytes(self.payload.clone())
        }

        fn payload(&self) -> &str {
            &self.payload
        }
    }

    impl Endpoint for StaticEndpoint {
        type Error = Infallible;
        fn respond(
            &mut self,
            _request: &mut Request,
        ) -> impl Future<Output = Result<Response, Self::Error>> {
            let mut response = Response::new(self.response_body());
            if let Some(value) = self.vary.clone() {
                response.headers_mut().insert(VARY, value);
            }
            ready(Ok(response))
        }
    }

    fn request_with_encoding(value: Option<&str>) -> Request {
        let mut request = Request::new(Body::empty());
        if let Some(value) = value {
            request
                .headers_mut()
                .insert(ACCEPT_ENCODING, HeaderValue::from_str(value).unwrap());
        }
        request
    }

    async fn decode_gzip(body: Body) -> String {
        let bytes = body.into_bytes().await.unwrap();
        let mut decoder = GzDecoder::new(bytes.as_ref());
        let mut output = String::new();
        decoder.read_to_string(&mut output).unwrap();
        output
    }

    async fn decode_deflate(body: Body) -> String {
        let bytes = body.into_bytes().await.unwrap();
        let mut decoder = ZlibDecoder::new(bytes.as_ref());
        let mut output = String::new();
        decoder.read_to_string(&mut output).unwrap();
        output
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn compresses_with_gzip_when_client_accepts() {
        let middleware = CompressionMiddleware::new().minimum_size(0);
        let mut request = request_with_encoding(Some("gzip"));
        let endpoint = StaticEndpoint::new(&"Hello World!".repeat(50));

        let response = apply(&middleware, &mut request, endpoint.clone())
            .await
            .unwrap();
        let headers = response.headers().clone();
        let decoded = decode_gzip(response.into_body()).await;

        assert_eq!(decoded, endpoint.payload());
        assert_eq!(
            headers
                .get(CONTENT_ENCODING)
                .and_then(|value| value.to_str().ok()),
            Some("gzip")
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn skips_compression_without_matching_encoding_and_sets_vary() {
        let middleware = CompressionMiddleware::new().minimum_size(0);
        let mut request = request_with_encoding(None);
        let endpoint = StaticEndpoint::new("plain body");

        let mut response = apply(&middleware, &mut request, endpoint.clone())
            .await
            .unwrap();

        assert!(response.headers().get(CONTENT_ENCODING).is_none());
        assert_eq!(
            response
                .headers()
                .get(VARY)
                .and_then(|value| value.to_str().ok()),
            Some("Accept-Encoding")
        );
        let body = response
            .body_mut()
            .take()
            .unwrap()
            .into_bytes()
            .await
            .unwrap();
        assert_eq!(body.as_ref(), endpoint.payload().as_bytes());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn honors_deflate_quality_order() {
        let middleware = CompressionMiddleware::new().minimum_size(0);
        let mut request = request_with_encoding(Some("gzip;q=0.5, deflate;q=1"));
        let endpoint = StaticEndpoint::new(&"payload".repeat(80));

        let response = apply(&middleware, &mut request, endpoint.clone())
            .await
            .unwrap();
        let headers = response.headers().clone();
        let decoded = decode_deflate(response.into_body()).await;

        assert_eq!(decoded, endpoint.payload());
        assert_eq!(
            headers
                .get(CONTENT_ENCODING)
                .and_then(|value| value.to_str().ok()),
            Some("deflate")
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn enforces_minimum_size_without_emitting_vary() {
        let payload = "tiny";
        let middleware = CompressionMiddleware::new().minimum_size(payload.len() + 1);
        let endpoint = StaticEndpoint::new(payload);

        for accept_encoding in [Some("gzip"), None] {
            let mut request = request_with_encoding(accept_encoding);
            let mut response = apply(&middleware, &mut request, endpoint.clone())
                .await
                .unwrap();
            assert!(response.headers().get(CONTENT_ENCODING).is_none());
            assert!(response.headers().get(VARY).is_none());

            let body = response
                .body_mut()
                .take()
                .unwrap()
                .into_bytes()
                .await
                .unwrap();
            assert_eq!(body.as_ref(), payload.as_bytes());
        }
    }

    #[derive(Clone)]
    struct FnEndpoint<F>(F);

    impl<F> Endpoint for FnEndpoint<F>
    where
        F: Fn() -> Response + Clone + Send + Sync + 'static,
    {
        type Error = Infallible;
        fn respond(
            &mut self,
            _request: &mut Request,
        ) -> impl Future<Output = Result<Response, Self::Error>> {
            ready(Ok((self.0)()))
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn compresses_streaming_bodies_of_unknown_length() {
        let middleware = CompressionMiddleware::new().minimum_size(0);
        let mut request = request_with_encoding(Some("gzip"));
        let endpoint = FnEndpoint(|| {
            let stream = futures_util::stream::iter(vec![
                Ok::<_, Infallible>("first streamed chunk "),
                Ok::<_, Infallible>("second streamed chunk"),
            ]);
            Response::new(Body::from_stream(stream))
        });

        let response = apply(&middleware, &mut request, endpoint.clone())
            .await
            .unwrap();

        assert_eq!(
            response
                .headers()
                .get(CONTENT_ENCODING)
                .and_then(|value| value.to_str().ok()),
            Some("gzip")
        );
        assert!(response.headers().get(CONTENT_LENGTH).is_none());
        let decoded = decode_gzip(response.into_body()).await;
        assert_eq!(decoded, "first streamed chunk second streamed chunk");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn skips_sse_streaming_bodies() {
        let middleware = CompressionMiddleware::new().minimum_size(0);
        let mut request = request_with_encoding(Some("gzip"));
        let endpoint = FnEndpoint(|| {
            let stream = futures_util::stream::iter(vec![Ok::<_, Infallible>("data: hello\n\n")]);
            let mut response = Response::new(Body::from_stream(stream));
            response
                .headers_mut()
                .insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
            response
        });

        let response = apply(&middleware, &mut request, endpoint.clone())
            .await
            .unwrap();

        assert!(response.headers().get(CONTENT_ENCODING).is_none());
        let body = response.into_body().into_string().await.unwrap();
        assert_eq!(body, "data: hello\n\n");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn skips_already_compressed_content_types() {
        let middleware = CompressionMiddleware::new().minimum_size(0);
        let mut request = request_with_encoding(Some("gzip"));
        let payload = "fake png bytes".repeat(50);
        let body = payload.clone();
        let endpoint = FnEndpoint(move || {
            let mut response = Response::new(Body::from_bytes(body.clone()));
            response
                .headers_mut()
                .insert(CONTENT_TYPE, HeaderValue::from_static("image/png"));
            response
        });

        let response = apply(&middleware, &mut request, endpoint.clone())
            .await
            .unwrap();

        assert!(response.headers().get(CONTENT_ENCODING).is_none());
        let body = response.into_body().into_string().await.unwrap();
        assert_eq!(body, payload);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn skips_responses_that_are_already_encoded() {
        let middleware = CompressionMiddleware::new().minimum_size(0);
        let mut request = request_with_encoding(Some("gzip"));
        let payload = "already encoded".repeat(50);
        let body = payload.clone();
        let endpoint = FnEndpoint(move || {
            let mut response = Response::new(Body::from_bytes(body.clone()));
            response
                .headers_mut()
                .insert(CONTENT_ENCODING, HeaderValue::from_static("br"));
            response
        });

        let response = apply(&middleware, &mut request, endpoint.clone())
            .await
            .unwrap();

        assert_eq!(
            response
                .headers()
                .get(CONTENT_ENCODING)
                .and_then(|value| value.to_str().ok()),
            Some("br")
        );
        let body = response.into_body().into_string().await.unwrap();
        assert_eq!(body, payload);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn wildcard_does_not_override_explicit_zero_quality() {
        let middleware = CompressionMiddleware::new()
            .encodings([CompressionEncoding::Gzip, CompressionEncoding::Deflate])
            .minimum_size(0);
        // `gzip;q=0, *` forbids gzip; the wildcard covers deflate only.
        let mut request = request_with_encoding(Some("gzip;q=0, *"));
        let endpoint = StaticEndpoint::new(&"payload".repeat(80));

        let response = apply(&middleware, &mut request, endpoint.clone())
            .await
            .unwrap();
        let headers = response.headers().clone();
        let decoded = decode_deflate(response.into_body()).await;

        assert_eq!(decoded, endpoint.payload());
        assert_eq!(
            headers
                .get(CONTENT_ENCODING)
                .and_then(|value| value.to_str().ok()),
            Some("deflate")
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn specific_quality_beats_wildcard_quality() {
        let middleware = CompressionMiddleware::new()
            .encodings([CompressionEncoding::Gzip, CompressionEncoding::Deflate])
            .minimum_size(0);
        // `*` at q=1 applies to deflate; gzip keeps its explicit q=0.5.
        let mut request = request_with_encoding(Some("*, gzip;q=0.5"));
        let endpoint = StaticEndpoint::new(&"payload".repeat(80));

        let response = apply(&middleware, &mut request, endpoint.clone())
            .await
            .unwrap();
        let headers = response.headers().clone();
        let decoded = decode_deflate(response.into_body()).await;

        assert_eq!(decoded, endpoint.payload());
        assert_eq!(
            headers
                .get(CONTENT_ENCODING)
                .and_then(|value| value.to_str().ok()),
            Some("deflate")
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn appends_vary_header_once_and_preserves_wildcard() {
        let middleware = CompressionMiddleware::new().minimum_size(0);
        let endpoint = StaticEndpoint::new(&"payload".repeat(60))
            .with_vary(HeaderValue::from_static("Accept-Language"));

        for accept_encoding in [Some("gzip"), None] {
            let mut request = request_with_encoding(accept_encoding);
            let response = apply(&middleware, &mut request, endpoint.clone())
                .await
                .unwrap();
            let vary = response.headers().get(VARY).unwrap().to_str().unwrap();
            assert_eq!(vary, "Accept-Language, Accept-Encoding");
        }

        let wildcard_endpoint =
            StaticEndpoint::new(&"payload".repeat(60)).with_vary(HeaderValue::from_static("*"));
        let mut request = request_with_encoding(Some("gzip"));
        let response = apply(&middleware, &mut request, wildcard_endpoint)
            .await
            .unwrap();
        assert_eq!(response.headers().get(VARY).unwrap(), "*");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn skips_206_partial_content_responses() {
        use http::header::CONTENT_RANGE;

        let middleware = CompressionMiddleware::new().minimum_size(0);
        let slice = "compressible range payload ".repeat(40);
        let single_body = slice.clone();
        let single_range = FnEndpoint(move || {
            let mut response = Response::new(Body::from_bytes(single_body.clone()));
            *response.status_mut() = StatusCode::PARTIAL_CONTENT;
            response
                .headers_mut()
                .insert(CONTENT_TYPE, HeaderValue::from_static("text/plain"));
            response.headers_mut().insert(
                CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes 0-{}/5000", single_body.len() - 1)).unwrap(),
            );
            response
        });

        let mut request = request_with_encoding(Some("gzip"));
        let response = apply(&middleware, &mut request, single_range)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert!(response.headers().get(CONTENT_ENCODING).is_none());
        assert!(response.headers().get(VARY).is_none());
        assert_eq!(
            response
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some(format!("bytes 0-{}/5000", slice.len() - 1).as_str())
        );
        assert_eq!(response.into_body().into_string().await.unwrap(), slice);

        let multipart_payload = format!(
            "--b\r\nContent-Type: text/plain\r\nContent-Range: bytes 0-99/5000\r\n\r\n{}\r\n--b--\r\n",
            "a".repeat(100)
        );
        let multipart_body = multipart_payload.clone();
        let multi_range = FnEndpoint(move || {
            let stream =
                futures_util::stream::iter(vec![Ok::<_, Infallible>(multipart_body.clone())]);
            let mut response = Response::new(Body::from_stream(stream));
            *response.status_mut() = StatusCode::PARTIAL_CONTENT;
            response.headers_mut().insert(
                CONTENT_TYPE,
                HeaderValue::from_static("multipart/byteranges; boundary=b"),
            );
            response
        });

        let mut request = request_with_encoding(Some("gzip"));
        let response = apply(&middleware, &mut request, multi_range).await.unwrap();
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert!(response.headers().get(CONTENT_ENCODING).is_none());
        assert!(response.headers().get(VARY).is_none());
        assert_eq!(
            response.into_body().into_string().await.unwrap(),
            multipart_payload
        );
    }

    #[cfg(all(feature = "static-files", not(target_arch = "wasm32")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn leaves_static_dir_range_responses_uncompressed() {
        use crate::{
            routing::{build, Route},
            runtime::ServingThread,
            static_files::{BlockingFs, StaticDir},
        };
        use http::header::{CONTENT_RANGE, RANGE};

        let dir = tempfile::tempdir().unwrap();
        let content = "static file compressible line\n".repeat(100);
        std::fs::write(dir.path().join("notes.txt"), &content).unwrap();

        let router = build(
            Route::new((
                StaticDir::new("/s", dir.path(), &ServingThread::without_compio())
                    .filesystem(BlockingFs),
            ))
            .layer(CompressionMiddleware::new().minimum_size(0)),
        )
        .unwrap();

        let mut request = Request::new(Body::empty());
        *request.uri_mut() = "/s/notes.txt".parse().unwrap();
        *request.method_mut() = Method::GET;
        request
            .headers_mut()
            .insert(ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
        request
            .headers_mut()
            .insert(RANGE, HeaderValue::from_static("bytes=100-699"));

        let response = router.go(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert!(response.headers().get(CONTENT_ENCODING).is_none());
        assert!(response.headers().get(VARY).is_none());
        assert_eq!(
            response
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|value| value.to_str().ok()),
            Some(format!("bytes 100-699/{}", content.len()).as_str())
        );
        let body = response.into_body().into_bytes().await.unwrap();
        assert_eq!(body.as_ref(), &content.as_bytes()[100..=699]);
    }

    #[cfg(feature = "compress-br")]
    #[tokio::test(flavor = "multi_thread")]
    async fn compresses_with_brotli_buffered_and_streaming() {
        let middleware = CompressionMiddleware::new().minimum_size(0);
        let mut request = request_with_encoding(Some("br"));
        let endpoint = StaticEndpoint::new(&"Brotli payload! ".repeat(40));

        let response = apply(&middleware, &mut request, endpoint.clone())
            .await
            .unwrap();
        assert_eq!(
            response
                .headers()
                .get(CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("br")
        );
        let compressed = response.into_body().into_bytes().await.unwrap();
        let mut decoded = String::new();
        brotli::Decompressor::new(compressed.as_ref(), 4096)
            .read_to_string(&mut decoded)
            .unwrap();
        assert_eq!(decoded, endpoint.payload());

        // Streaming
        let mut stream_req = request_with_encoding(Some("br"));
        let stream_endpoint = FnEndpoint(|| {
            let stream = futures_util::stream::iter(vec![
                Ok::<_, Infallible>("brotli chunk 1 "),
                Ok::<_, Infallible>("brotli chunk 2"),
            ]);
            Response::new(Body::from_stream(stream))
        });
        let stream_resp = apply(&middleware, &mut stream_req, stream_endpoint)
            .await
            .unwrap();
        assert_eq!(
            stream_resp
                .headers()
                .get(CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("br")
        );
        let compressed = stream_resp.into_body().into_bytes().await.unwrap();
        let mut decoded = String::new();
        brotli::Decompressor::new(compressed.as_ref(), 4096)
            .read_to_string(&mut decoded)
            .unwrap();
        assert_eq!(decoded, "brotli chunk 1 brotli chunk 2");
    }

    #[cfg(all(feature = "compress-zstd", not(target_arch = "wasm32")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn compresses_with_zstd_buffered_and_streaming() {
        let middleware = CompressionMiddleware::new().minimum_size(0);
        let mut request = request_with_encoding(Some("zstd"));
        let endpoint = StaticEndpoint::new(&"Zstd payload! ".repeat(40));

        let response = apply(&middleware, &mut request, endpoint.clone())
            .await
            .unwrap();
        assert_eq!(
            response
                .headers()
                .get(CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("zstd")
        );
        let compressed = response.into_body().into_bytes().await.unwrap();
        let decoded = zstd::stream::decode_all(compressed.as_ref()).unwrap();
        assert_eq!(decoded, endpoint.payload().as_bytes());

        // Streaming
        let mut stream_req = request_with_encoding(Some("zstd"));
        let stream_endpoint = FnEndpoint(|| {
            let stream = futures_util::stream::iter(vec![
                Ok::<_, Infallible>("zstd chunk 1 "),
                Ok::<_, Infallible>("zstd chunk 2"),
            ]);
            Response::new(Body::from_stream(stream))
        });
        let stream_resp = apply(&middleware, &mut stream_req, stream_endpoint)
            .await
            .unwrap();
        assert_eq!(
            stream_resp
                .headers()
                .get(CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("zstd")
        );
        let compressed = stream_resp.into_body().into_bytes().await.unwrap();
        let decoded = zstd::stream::decode_all(compressed.as_ref()).unwrap();
        assert_eq!(decoded, b"zstd chunk 1 zstd chunk 2");
    }
}
