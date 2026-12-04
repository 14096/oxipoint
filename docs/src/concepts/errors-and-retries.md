# Errors, retries and throttling

## The error type

All fallible calls return `oxipoint::Result<T>`, an alias for `Result<T, oxipoint::Error>`.
`Error` is `#[non_exhaustive]`, so always keep a catch-all arm when matching.

| Variant       | Meaning                                                                                                                                        |
| ------------- | ---------------------------------------------------------------------------------------------------------------------------------------------- |
| `Auth`        | The identity platform refused a token (`code` such as `invalid_grant`, plus a message).                                                        |
| `Config`      | Bad local input: certificate, URL, or a request aimed at a foreign host.                                                                       |
| `Http`        | Non-2xx service response: `status`, service `code`, `message`, `request_id`. A failed Graph copy is reported as status 500, code `copyFailed`. |
| `Transport`   | Network or TLS failure.                                                                                                                        |
| `Deserialize` | The body did not match the expected type.                                                                                                      |
| `Io`          | Local I/O: the browser flow's loopback listener, a writer given to `download_to`, or a copy wait that timed out.                               |

`Error::status()` returns the HTTP status for `Http` errors, and `None` for the rest.

Helpers save you from matching on raw statuses:

| Method              | True when                                                   |
| ------------------- | ----------------------------------------------------------- |
| `is_not_found()`    | HTTP 404                                                    |
| `is_unauthorized()` | HTTP 401, or token acquisition failed (`Error::Auth`)       |
| `is_forbidden()`    | HTTP 403                                                    |
| `is_conflict()`     | HTTP 409 or 412 (for example a failed etag guard)           |
| `is_throttled()`    | HTTP 429 or 503, after the SDK ran out of retries           |
| `code()`            | returns the service error code of an `Http` or `Auth` error |
| `request_id()`      | returns the service request id of an `Http` error           |

## Handling errors

```rust
use oxipoint::Error;

match graph.me().get().await {
    Ok(me) => println!("{:?}", me.display_name),
    Err(e) if e.is_forbidden() => eprintln!("missing permission: {:?}", e.code()),
    Err(e) if e.is_not_found() => eprintln!("not found"),
    Err(Error::Auth { code, message }) => eprintln!("sign-in failed ({code:?}): {message}"),
    Err(e) => eprintln!("failed: {e}"),
}
```

### Treat "not found" as a value

```rust
async fn find_list(sp: &SharePointClient, title: &str) -> oxipoint::Result<Option<oxipoint::sharepoint::ListInfo>> {
    match sp.list_by_title(title).get().await {
        Ok(list) => Ok(Some(list)),
        Err(e) if e.is_not_found() => Ok(None),
        Err(e) => Err(e),
    }
}
```

### Log the request id

`Http` errors carry `request_id`. Include it in logs and in support tickets with Microsoft: it is
the fastest way for them to trace a failure. `Error::request_id()` returns it directly.

### Built-in logging

Enable the `tracing` cargo feature (off by default) and the transport emits
[`tracing`](https://docs.rs/tracing) events:

| Level   | Event                                                                            |
| ------- | -------------------------------------------------------------------------------- |
| `debug` | each request attempt: method, host, path, status, attempt number, elapsed ms     |
| `warn`  | a retry (status, attempt, delay), and a final failure (status, code, request id) |

Query strings, headers and tokens are never logged.

The SDK only emits events; your application decides where they go by installing a subscriber:

```toml
oxipoint = { version = "0.0.1-beta9", features = ["tracing"] }
tracing-subscriber = { version = "0.3", features = ["env-filter"] }
```

```rust
tracing_subscriber::fmt()
    .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
    .init();
// RUST_LOG=oxipoint=debug cargo run --example demo   (output goes to stderr)
```

Use `tracing-appender` for files, or any other `tracing` subscriber, to send the events elsewhere.

## Retries and throttling

Microsoft 365 throttles heavy callers. oxipoint handles this for you:

- **429**, **502**, **503** and **504** are retried up to **3 times** by default.
- It waits for the `Retry-After` header (seconds or an HTTP date) when present. Otherwise it backs
  off exponentially with jitter: about 1 s, 2 s, 4 s, ... up to 60 s.
- A `Retry-After` longer than the maximum delay (60 s by default) is not waited for; the error is
  returned immediately so your code can decide what to do.
- Connection failures are retried for every method. Timeouts are retried for idempotent requests only.
- After the last attempt, the final error is returned.
- To avoid performing a write twice, `502` and `504` are only retried for idempotent requests
  (`GET`, `HEAD`, `OPTIONS`), and `503` only when it carries `Retry-After`. `429` is always retried.
- A request with a streamed body (`body_reader`) is sent once and never retried.

Tune the count:

```rust
let graph = GraphClient::builder(cred).max_retries(5).build();
```

For everything else, supply a `TransportConfig`. It is `#[non_exhaustive]`, so build it with the
chained setters (it works for both clients):

```rust
use std::time::Duration;
use oxipoint::http::TransportConfig;
use reqwest::StatusCode;

let config = TransportConfig::default()
    .max_retries(6)
    .retry_delay(Duration::from_secs(2))      // base of the exponential backoff
    .max_retry_delay(Duration::from_secs(30)) // cap, also the longest Retry-After we wait for
    .connect_timeout(Duration::from_secs(10)) // default 30 s
    .read_timeout(Duration::from_secs(30))    // default 60 s between reads
    .timeout(Duration::from_secs(300))        // optional limit for a whole request
    .retry_statuses([StatusCode::TOO_MANY_REQUESTS, StatusCode::SERVICE_UNAVAILABLE]);

let sp = SharePointClient::with_config(site_url, cred.clone(), config.clone())?;
let graph = GraphClient::builder(cred).transport_config(config).build();
```

### Timeouts

Requests no longer wait forever: connecting is limited to 30 seconds and each read of the response
to 60 seconds. The read timeout limits idle time, not total time, so large downloads still work.
Set `timeout` to also bound the whole request, which includes downloading the body.

### Sharing an HTTP client

Pass your own `reqwest::Client` (proxy, extra TLS roots, connection pool) with
`TransportConfig::client`, and reuse it for both clients:

```rust
let http = reqwest::Client::builder().proxy(reqwest::Proxy::https("http://proxy:8080")?).build()?;
let config = TransportConfig::default().client(http);
```

The connect and read timeouts and the redirect policy of the config apply to clients oxipoint
builds itself, not to one you provide.

### Redirects

At most 10 redirects are followed, and a redirect from `https` to `http` is refused. reqwest drops
the `Authorization` header when a redirect leaves the host.

### Inside batches

A throttled call inside a `$batch` is **not** retried automatically, because part of a batch cannot
be replayed safely. Inspect `BatchResult::retry_after()` and resend those calls in a new batch.
See [batching](../graph/sharing-search-batch.md).

## Credential safety

The bearer token is only sent to the client's own host. A request or continuation link that points
elsewhere fails with `Error::Config`. The deliberate exceptions are pre-authorized URLs, called
without a token: the upload session of large Graph uploads and the monitor URL of a Graph copy.

Secrets are wrapped in `Secret` and print as `[REDACTED]` in `Debug` output; errors never contain
them.
