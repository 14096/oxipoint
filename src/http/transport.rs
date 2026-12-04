use std::{
    sync::Arc,
    time::{Duration, SystemTime},
};

use bytes::Bytes;
use reqwest::{
    StatusCode,
    header::{CONTENT_TYPE, HeaderMap, HeaderValue, RETRY_AFTER},
    redirect,
};
use serde_json::Value;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use url::Url;

use super::{Body, RawRequest, Response};
use crate::{Error, Result, auth::TokenCredential};

const MAX_REDIRECTS: usize = 10;

/// Tunable behavior of a [`Transport`].
///
/// Start from [`TransportConfig::default`] and chain the setters:
///
/// ```
/// use std::time::Duration;
/// use oxipoint::http::TransportConfig;
///
/// let config = TransportConfig::default()
///     .max_retries(5)
///     .retry_delay(Duration::from_secs(2))
///     .timeout(Duration::from_secs(300));
/// ```
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct TransportConfig {
    /// Maximum number of retries for throttled or failed requests.
    pub max_retries: u32,
    /// Base delay of the exponential backoff, used when a throttled response has no
    /// `Retry-After` header. Attempt `n` waits `base * 2^(n-1)` with jitter, up to
    /// [`max_retry_delay`](Self::max_retry_delay).
    pub default_retry_delay: Duration,
    /// Longest wait between attempts. A `Retry-After` above this value is not waited for:
    /// the error is returned immediately.
    pub max_retry_delay: Duration,
    /// Statuses that may be retried (default 429, 502, 503, 504). 429 is always retried;
    /// 503 is retried for non-idempotent requests only with a `Retry-After`; the others only
    /// for idempotent requests (`GET`, `HEAD`, `OPTIONS`).
    pub retry_statuses: Vec<StatusCode>,
    /// Retry connection failures (any method) and timeouts (idempotent requests only).
    pub retry_network_errors: bool,
    /// Time allowed to establish a connection (default 30 seconds).
    pub connect_timeout: Duration,
    /// Time allowed between two reads of a response (default 60 seconds). Unlike
    /// [`timeout`](Self::timeout) it does not limit how long a large download may take.
    pub read_timeout: Duration,
    /// Optional limit for a whole request, including reading the body.
    pub timeout: Option<Duration>,
    /// Headers added to every request.
    pub default_headers: HeaderMap,
    /// A preconfigured client (proxy, TLS roots, pool settings). When set, the connect and
    /// read timeouts and the redirect policy of this configuration are not applied to it.
    pub client: Option<reqwest::Client>,
}

impl Default for TransportConfig {
    fn default() -> Self {
        Self {
            max_retries: 3,
            default_retry_delay: Duration::from_secs(1),
            max_retry_delay: Duration::from_secs(60),
            retry_statuses: vec![
                StatusCode::TOO_MANY_REQUESTS,
                StatusCode::BAD_GATEWAY,
                StatusCode::SERVICE_UNAVAILABLE,
                StatusCode::GATEWAY_TIMEOUT,
            ],
            retry_network_errors: true,
            connect_timeout: Duration::from_secs(30),
            read_timeout: Duration::from_secs(60),
            timeout: None,
            default_headers: HeaderMap::new(),
            client: None,
        }
    }
}

impl TransportConfig {
    /// Sets [`max_retries`](Self::max_retries).
    pub fn max_retries(mut self, n: u32) -> Self {
        self.max_retries = n;
        self
    }

    /// Sets [`default_retry_delay`](Self::default_retry_delay).
    pub fn retry_delay(mut self, delay: Duration) -> Self {
        self.default_retry_delay = delay;
        self
    }

    /// Sets [`max_retry_delay`](Self::max_retry_delay).
    pub fn max_retry_delay(mut self, delay: Duration) -> Self {
        self.max_retry_delay = delay;
        self
    }

    /// Sets [`retry_statuses`](Self::retry_statuses).
    pub fn retry_statuses(mut self, statuses: impl IntoIterator<Item = StatusCode>) -> Self {
        self.retry_statuses = statuses.into_iter().collect();
        self
    }

    /// Sets [`retry_network_errors`](Self::retry_network_errors).
    pub fn retry_network_errors(mut self, retry: bool) -> Self {
        self.retry_network_errors = retry;
        self
    }

    /// Sets [`connect_timeout`](Self::connect_timeout).
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// Sets [`read_timeout`](Self::read_timeout).
    pub fn read_timeout(mut self, timeout: Duration) -> Self {
        self.read_timeout = timeout;
        self
    }

    /// Sets [`timeout`](Self::timeout).
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Sets [`default_headers`](Self::default_headers).
    pub fn default_headers(mut self, headers: HeaderMap) -> Self {
        self.default_headers = headers;
        self
    }

    /// Uses a shared, preconfigured [`reqwest::Client`] (see [`client`](Self::client)).
    pub fn client(mut self, client: reqwest::Client) -> Self {
        self.client = Some(client);
        self
    }

    fn build_client(&self) -> reqwest::Client {
        if let Some(c) = &self.client {
            return c.clone();
        }
        let policy = redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                attempt.error("too many redirects")
            } else if attempt.url().scheme() != "https"
                && attempt.previous().iter().any(|u| u.scheme() == "https")
            {
                attempt.error("refusing to follow a redirect from https to http")
            } else {
                attempt.follow()
            }
        });
        let mut b = reqwest::Client::builder()
            .connect_timeout(self.connect_timeout)
            .read_timeout(self.read_timeout)
            .redirect(policy);
        if let Some(t) = self.timeout {
            b = b.timeout(t);
        }
        b.build().unwrap_or_default()
    }
}

/// Authenticated HTTP transport shared by all API handles.
///
/// It attaches a bearer token from the [`TokenCredential`], retries throttled
/// requests and converts error responses to [`Error::Http`].
#[derive(Debug)]
pub struct Transport {
    client: reqwest::Client,
    credential: Arc<dyn TokenCredential>,
    scope: String,
    base_url: String,
    config: TransportConfig,
}

impl Transport {
    /// Creates a transport that requests tokens for `scope` and resolves relative
    /// targets against `base_url`.
    pub fn new(
        credential: Arc<dyn TokenCredential>,
        scope: impl Into<String>,
        base_url: impl Into<String>,
        config: TransportConfig,
    ) -> Self {
        Self {
            client: config.build_client(),
            credential,
            scope: scope.into(),
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            config,
        }
    }

    /// The base URL relative targets are resolved against.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub(crate) fn build_url(&self, req: &RawRequest) -> Result<Url> {
        let full = if req.target.starts_with("http://") || req.target.starts_with("https://") {
            req.target.clone()
        } else if req.target.starts_with('/') {
            format!("{}{}", self.base_url, req.target)
        } else {
            format!("{}/{}", self.base_url, req.target)
        };
        let mut url =
            Url::parse(&full).map_err(|e| Error::Config(format!("invalid URL '{full}': {e}")))?;
        if !req.anonymous {
            let base = Url::parse(&self.base_url).map_err(|e| Error::Config(e.to_string()))?;
            let same_host = url.scheme() == base.scheme()
                && url.host_str() == base.host_str()
                && url.port_or_known_default() == base.port_or_known_default();
            if !same_host {
                return Err(Error::Config(format!(
                    "refusing to send credentials to a different host: {}",
                    url.host_str().unwrap_or("")
                )));
            }
        }
        if !req.query.is_empty() {
            url.query_pairs_mut().extend_pairs(req.query.iter());
        }
        Ok(url)
    }

    /// Sends a request, retrying throttled responses, and returns the 2xx response.
    pub async fn send(&self, req: &RawRequest) -> Result<Response> {
        let resp = self.execute(req).await?;
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = resp.bytes().await?;
        Ok(Response {
            status,
            headers,
            body,
        })
    }

    /// Like [`Transport::send`] but returns as soon as a 2xx status is seen, leaving the body
    /// to be read in chunks. Retries, authentication and error mapping are identical.
    pub async fn send_stream(&self, req: &RawRequest) -> Result<StreamResponse> {
        Ok(StreamResponse {
            inner: self.execute(req).await?,
        })
    }

    /// Runs the request until it succeeds, fails with a non-retryable status or runs out of
    /// retries. A non-2xx body is read in full and mapped to [`Error::Http`].
    async fn execute(&self, req: &RawRequest) -> Result<reqwest::Response> {
        let url = self.build_url(req)?;
        let idempotent = matches!(req.method.as_str(), "GET" | "HEAD" | "OPTIONS");
        // A streamed body is consumed by the first attempt and cannot be replayed.
        let max_retries = if matches!(req.body, Body::Stream(_)) {
            0
        } else {
            self.config.max_retries
        };
        let json_body = match &req.body {
            Body::Json(v) => Some(Bytes::from(serde_json::to_vec(v)?)),
            _ => None,
        };
        let mut attempt = 0;
        loop {
            let mut rb = self.client.request(req.method.clone(), url.clone());
            if !req.anonymous {
                let token = self.credential.get_token(&self.scope).await?;
                rb = rb.bearer_auth(token.secret().expose());
            }
            rb = rb
                .headers(self.config.default_headers.clone())
                .headers(req.headers.clone());
            rb = match &req.body {
                Body::None if matches!(req.method.as_str(), "POST" | "PUT" | "PATCH") => {
                    rb.header(reqwest::header::CONTENT_LENGTH, 0)
                }
                Body::None => rb,
                Body::Json(_) => {
                    if !req.headers.contains_key(CONTENT_TYPE)
                        && !self.config.default_headers.contains_key(CONTENT_TYPE)
                    {
                        rb = rb.header(CONTENT_TYPE, HeaderValue::from_static("application/json"));
                    }
                    rb.body(json_body.clone().unwrap_or_default())
                }
                Body::Bytes(b) => rb.body(b.clone()),
                Body::Stream(s) => match s.take() {
                    Some(body) => rb.body(body),
                    None => {
                        return Err(Error::Config(
                            "a streamed request body can only be sent once".into(),
                        ));
                    }
                },
            };
            #[cfg(feature = "tracing")]
            let started = std::time::Instant::now();
            let resp = match rb.send().await {
                Ok(r) => r,
                Err(e) => {
                    let retryable = self.config.retry_network_errors
                        && (e.is_connect() || (idempotent && e.is_timeout()));
                    if retryable && attempt < max_retries {
                        attempt += 1;
                        let delay = self.backoff(attempt);
                        #[cfg(feature = "tracing")]
                        tracing::warn!(
                            error = %e,
                            attempt,
                            max_retries,
                            delay_ms = delay.as_millis() as u64,
                            "oxipoint retrying after a network error"
                        );
                        tokio::time::sleep(delay).await;
                        continue;
                    }
                    return Err(e.into());
                }
            };
            let status = resp.status();
            #[cfg(feature = "tracing")]
            tracing::debug!(
                method = %req.method,
                host = url.host_str().unwrap_or(""),
                path = url.path(),
                status = status.as_u16(),
                attempt,
                elapsed_ms = started.elapsed().as_millis() as u64,
                "oxipoint request"
            );
            if status.is_success() {
                return Ok(resp);
            }
            let headers = resp.headers().clone();
            let body = resp.bytes().await?;
            let listed = self.config.retry_statuses.contains(&status);
            let retryable = listed
                && match status {
                    StatusCode::TOO_MANY_REQUESTS => true,
                    StatusCode::SERVICE_UNAVAILABLE => {
                        idempotent || headers.contains_key(RETRY_AFTER)
                    }
                    _ => idempotent,
                };
            if retryable && attempt < max_retries {
                let delay = match retry_after(&headers) {
                    Some(d) => Some(d).filter(|d| *d <= self.config.max_retry_delay),
                    None => Some(self.backoff(attempt + 1)),
                };
                if let Some(delay) = delay {
                    attempt += 1;
                    #[cfg(feature = "tracing")]
                    tracing::warn!(
                        status = status.as_u16(),
                        attempt,
                        max_retries,
                        delay_ms = delay.as_millis() as u64,
                        "oxipoint retrying request"
                    );
                    tokio::time::sleep(delay).await;
                    continue;
                }
            }
            let err = parse_service_error(status, &headers, &body);
            #[cfg(feature = "tracing")]
            tracing::warn!(
                status = status.as_u16(),
                code = err.code().unwrap_or(""),
                request_id = err.request_id().unwrap_or(""),
                "oxipoint request failed"
            );
            return Err(err);
        }
    }

    /// Exponential backoff for the given (1-based) retry, with 50-100% jitter.
    fn backoff(&self, attempt: u32) -> Duration {
        let exp = self
            .config
            .default_retry_delay
            .saturating_mul(1u32 << (attempt - 1).min(16))
            .min(self.config.max_retry_delay);
        exp.mul_f64(0.5 + rand::random::<f64>() * 0.5)
    }
}

/// A successful response whose body has not been read yet.
#[derive(Debug)]
pub struct StreamResponse {
    inner: reqwest::Response,
}

impl StreamResponse {
    /// Status code.
    pub fn status(&self) -> StatusCode {
        self.inner.status()
    }

    /// Response headers.
    pub fn headers(&self) -> &HeaderMap {
        self.inner.headers()
    }

    /// Reads the next chunk of the body, or `None` at the end.
    pub async fn chunk(&mut self) -> Result<Option<Bytes>> {
        Ok(self.inner.chunk().await?)
    }

    /// Copies the rest of the body into `writer` and returns the number of bytes written.
    ///
    /// On a read failure the writer keeps what was written so far.
    pub async fn copy_to<W: AsyncWrite + Unpin>(mut self, writer: &mut W) -> Result<u64> {
        let mut total = 0u64;
        while let Some(chunk) = self.chunk().await? {
            writer.write_all(&chunk).await?;
            total += chunk.len() as u64;
        }
        writer.flush().await?;
        Ok(total)
    }
}

/// Parses `Retry-After` as delta-seconds or an HTTP date.
fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let v = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(secs) = v.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    let at = httpdate::parse_http_date(v).ok()?;
    Some(at.duration_since(SystemTime::now()).unwrap_or_default())
}

/// Converts an error response (Graph, SharePoint light or verbose format) to [`Error::Http`].
pub(crate) fn parse_service_error(status: StatusCode, headers: &HeaderMap, body: &[u8]) -> Error {
    let request_id = ["request-id", "client-request-id", "sprequestguid"]
        .iter()
        .find_map(|h| headers.get(*h))
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let mut code = None;
    let mut message = None;
    if let Ok(doc) = serde_json::from_slice::<Value>(body)
        && let Some(err) = doc.get("error").or_else(|| doc.get("odata.error"))
    {
        code = err.get("code").and_then(Value::as_str).map(str::to_owned);
        message = match err.get("message") {
            Some(Value::String(s)) => Some(s.clone()),
            Some(m) => m.get("value").and_then(Value::as_str).map(str::to_owned),
            None => None,
        };
    }
    let message = message.unwrap_or_else(|| String::from_utf8_lossy(body).into_owned());
    Error::Http {
        status,
        code,
        message,
        request_id,
    }
}

#[cfg(test)]
mod tests;
