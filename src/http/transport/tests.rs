use super::*;
use crate::auth::StaticTokenCredential;
use reqwest::Method;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, method, path},
};

fn transport(base: &str, retries: u32) -> Transport {
    Transport::new(
        Arc::new(StaticTokenCredential::new("tok")),
        "scope",
        base,
        TransportConfig::default()
            .max_retries(retries)
            .retry_delay(Duration::from_millis(1)),
    )
}

fn assert_http(e: Error, expected: StatusCode) {
    match e {
        Error::Http { status, .. } => assert_eq!(status, expected),
        other => panic!("expected an HTTP error with {expected}, got {other:?}"),
    }
}

#[tokio::test]
async fn attaches_bearer_and_returns_body() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/a"))
        .and(header("authorization", "Bearer tok"))
        .respond_with(ResponseTemplate::new(200).set_body_string("hi"))
        .mount(&server)
        .await;
    let r = transport(&server.uri(), 0)
        .send(&RawRequest::new(Method::GET, "/a"))
        .await
        .unwrap();
    assert_eq!(
        (r.status, r.text()),
        (reqwest::StatusCode::OK, "hi".to_string())
    );
}

#[tokio::test]
async fn parses_graph_error() {
    let server = MockServer::start().await;
    Mock::given(path("/x"))
        .respond_with(
            ResponseTemplate::new(404)
                .insert_header("request-id", "rid")
                .set_body_json(
                    serde_json::json!({"error":{"code":"itemNotFound","message":"gone"}}),
                ),
        )
        .mount(&server)
        .await;
    let e = transport(&server.uri(), 0)
        .send(&RawRequest::new(Method::GET, "/x"))
        .await
        .unwrap_err();
    match e {
        Error::Http {
            status,
            code,
            message,
            request_id,
        } => {
            assert_eq!(status, 404);
            assert_eq!(code.as_deref(), Some("itemNotFound"));
            assert_eq!(message, "gone");
            assert_eq!(request_id.as_deref(), Some("rid"));
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn parses_sharepoint_errors() {
    let h = HeaderMap::new();
    let parse = |status, body: &[u8]| match parse_service_error(status, &h, body) {
        Error::Http { code, message, .. } => (code, message),
        other => panic!("unexpected {other:?}"),
    };
    let verbose = br#"{"error":{"code":"-1, Sys","message":{"lang":"en","value":"bad"}}}"#;
    let light = br#"{"odata.error":{"code":"c","message":{"value":"m"}}}"#;
    assert_eq!(
        parse(StatusCode::BAD_REQUEST, verbose),
        (Some("-1, Sys".to_string()), "bad".to_string())
    );
    assert_eq!(
        parse(StatusCode::BAD_REQUEST, light),
        (Some("c".to_string()), "m".to_string())
    );
    assert_eq!(
        parse(StatusCode::INTERNAL_SERVER_ERROR, b"plain"),
        (None, "plain".to_string())
    );
}

#[tokio::test]
async fn retries_429_with_retry_after() {
    let server = MockServer::start().await;
    Mock::given(path("/r"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(path("/r"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let r = transport(&server.uri(), 2)
        .send(&RawRequest::new(Method::GET, "/r"))
        .await
        .unwrap();
    assert_eq!(r.status, reqwest::StatusCode::OK);
}

#[tokio::test]
async fn gives_up_after_max_retries() {
    let server = MockServer::start().await;
    Mock::given(path("/r"))
        .respond_with(ResponseTemplate::new(503).insert_header("Retry-After", "0"))
        .mount(&server)
        .await;
    let e = transport(&server.uri(), 2)
        .send(&RawRequest::new(Method::GET, "/r"))
        .await
        .unwrap_err();
    assert_eq!(e.status(), Some(reqwest::StatusCode::SERVICE_UNAVAILABLE));
    assert_eq!(server.received_requests().await.unwrap().len(), 3);
}

#[tokio::test]
async fn post_is_not_retried_after_a_gateway_timeout() {
    let server = MockServer::start().await;
    Mock::given(path("/r"))
        .respond_with(ResponseTemplate::new(504))
        .mount(&server)
        .await;
    let e = transport(&server.uri(), 2)
        .send(&RawRequest::new(Method::POST, "/r"))
        .await
        .unwrap_err();
    assert_eq!(e.status(), Some(reqwest::StatusCode::GATEWAY_TIMEOUT));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn throttled_post_with_retry_after_is_retried() {
    let server = MockServer::start().await;
    Mock::given(path("/r"))
        .respond_with(ResponseTemplate::new(503).insert_header("Retry-After", "0"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(path("/r"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let r = transport(&server.uri(), 2)
        .send(&RawRequest::new(Method::POST, "/r"))
        .await
        .unwrap();
    assert_eq!(r.status, reqwest::StatusCode::OK);
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn bodyless_writes_send_content_length_zero() {
    let server = MockServer::start().await;
    Mock::given(path("/r"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let t = transport(&server.uri(), 0);
    for m in [Method::POST, Method::PUT, Method::PATCH] {
        t.send(&RawRequest::new(m, "/r")).await.unwrap();
    }
    for r in server.received_requests().await.unwrap() {
        assert_eq!(r.headers.get("content-length").unwrap(), "0");
    }
}

#[tokio::test]
async fn rejects_foreign_host_but_allows_anonymous() {
    let t = transport("https://graph.example.com/v1", 0);
    let e = t
        .build_url(&RawRequest::new(Method::GET, "https://evil.example.org/x"))
        .unwrap_err();
    assert!(matches!(e, Error::Config(_)));
    let mut r = RawRequest::new(Method::PUT, "https://upload.example.org/x");
    r.anonymous = true;
    assert!(t.build_url(&r).is_ok());
}

#[test]
fn builds_url_with_query() {
    let t = transport("https://g.example.com/v1/", 0);
    let mut r = RawRequest::new(Method::GET, "/me");
    r.query.push(("$select".into(), "a b".into()));
    assert_eq!(
        t.build_url(&r).unwrap().as_str(),
        "https://g.example.com/v1/me?%24select=a+b"
    );
}

#[tokio::test]
async fn streams_body_in_chunks_and_copies_to_writer() {
    let server = MockServer::start().await;
    let data = vec![7u8; 1 << 20];
    Mock::given(method("GET"))
        .and(path("/big"))
        .and(header("authorization", "Bearer tok"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(data.clone()))
        .mount(&server)
        .await;
    let t = transport(&server.uri(), 0);
    let mut s = t
        .send_stream(&RawRequest::new(Method::GET, "/big"))
        .await
        .unwrap();
    assert_eq!(s.status(), reqwest::StatusCode::OK);
    let first = s.chunk().await.unwrap().unwrap();
    assert!(!first.is_empty());

    let mut out = Vec::new();
    let n = t
        .send_stream(&RawRequest::new(Method::GET, "/big"))
        .await
        .unwrap()
        .copy_to(&mut out)
        .await
        .unwrap();
    assert_eq!(n, 1_048_576);
    assert_eq!(out, data);
}

#[tokio::test]
async fn stream_retries_before_handing_out_the_body() {
    let server = MockServer::start().await;
    Mock::given(path("/r"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(path("/r"))
        .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
        .mount(&server)
        .await;
    let t = transport(&server.uri(), 2);
    let mut out = Vec::new();
    t.send_stream(&RawRequest::new(Method::GET, "/r"))
        .await
        .unwrap()
        .copy_to(&mut out)
        .await
        .unwrap();
    assert_eq!(out, b"ok");
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn stream_maps_error_status() {
    let server = MockServer::start().await;
    Mock::given(path("/missing"))
        .respond_with(
            ResponseTemplate::new(404).set_body_json(
                serde_json::json!({"error":{"code":"itemNotFound","message":"gone"}}),
            ),
        )
        .mount(&server)
        .await;
    let t = transport(&server.uri(), 0);
    let e = t
        .send_stream(&RawRequest::new(Method::GET, "/missing"))
        .await
        .unwrap_err();
    assert_eq!(e.status(), Some(reqwest::StatusCode::NOT_FOUND));
}

#[tokio::test]
async fn stream_refuses_foreign_host() {
    let server = MockServer::start().await;
    let t = transport(&server.uri(), 0);
    let e = t
        .send_stream(&RawRequest::new(Method::GET, "https://evil.example.org/x"))
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Config(_)));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[test]
fn retry_after_accepts_seconds_and_http_dates() {
    let mut h = HeaderMap::new();
    h.insert(RETRY_AFTER, HeaderValue::from_static("7"));
    assert_eq!(retry_after(&h), Some(Duration::from_secs(7)));
    h.insert(
        RETRY_AFTER,
        HeaderValue::from_static("Fri, 31 Dec 1999 23:59:59 GMT"),
    );
    assert_eq!(retry_after(&h), Some(Duration::ZERO));
    h.insert(RETRY_AFTER, HeaderValue::from_static("soon"));
    assert_eq!(retry_after(&h), None);
    assert_eq!(retry_after(&HeaderMap::new()), None);
}

#[test]
fn backoff_grows_and_is_capped() {
    let t = Transport::new(
        Arc::new(StaticTokenCredential::new("tok")),
        "scope",
        "https://g.example.com",
        TransportConfig::default()
            .retry_delay(Duration::from_secs(1))
            .max_retry_delay(Duration::from_secs(5)),
    );
    for _ in 0..50 {
        assert!(t.backoff(1) <= Duration::from_secs(1));
        assert!(t.backoff(2) >= Duration::from_secs(1));
        assert!(t.backoff(2) <= Duration::from_secs(2));
        assert!(t.backoff(30) <= Duration::from_secs(5));
    }
}

#[tokio::test]
async fn retry_after_above_the_cap_fails_fast() {
    let server = MockServer::start().await;
    Mock::given(path("/r"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "3600"))
        .mount(&server)
        .await;
    let e = transport(&server.uri(), 3)
        .send(&RawRequest::new(Method::GET, "/r"))
        .await
        .unwrap_err();
    assert_http(e, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn bad_gateway_is_retried_for_get_but_not_post() {
    let server = MockServer::start().await;
    Mock::given(path("/r"))
        .respond_with(ResponseTemplate::new(502))
        .mount(&server)
        .await;
    let t = transport(&server.uri(), 2);
    let e = t
        .send(&RawRequest::new(Method::GET, "/r"))
        .await
        .unwrap_err();
    assert_http(e, StatusCode::BAD_GATEWAY);
    assert_eq!(server.received_requests().await.unwrap().len(), 3);
    server.reset().await;
    Mock::given(path("/r"))
        .respond_with(ResponseTemplate::new(502))
        .mount(&server)
        .await;
    t.send(&RawRequest::new(Method::POST, "/r"))
        .await
        .unwrap_err();
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn retry_statuses_are_configurable() {
    let server = MockServer::start().await;
    Mock::given(path("/r"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let t = Transport::new(
        Arc::new(StaticTokenCredential::new("tok")),
        "scope",
        server.uri(),
        TransportConfig::default()
            .max_retries(2)
            .retry_delay(Duration::from_millis(1))
            .retry_statuses([StatusCode::INTERNAL_SERVER_ERROR]),
    );
    t.send(&RawRequest::new(Method::GET, "/r"))
        .await
        .unwrap_err();
    assert_eq!(server.received_requests().await.unwrap().len(), 3);
}

#[tokio::test]
async fn connection_failures_are_retried_then_reported() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let e = transport(&base, 2)
        .send(&RawRequest::new(Method::GET, "/x"))
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Transport(_)));
}

#[tokio::test]
async fn a_stalled_server_hits_the_timeout() {
    let server = MockServer::start().await;
    Mock::given(path("/slow"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(5)))
        .mount(&server)
        .await;
    let t = Transport::new(
        Arc::new(StaticTokenCredential::new("tok")),
        "scope",
        server.uri(),
        TransportConfig::default()
            .max_retries(0)
            .timeout(Duration::from_millis(100)),
    );
    let e = t
        .send(&RawRequest::new(Method::GET, "/slow"))
        .await
        .unwrap_err();
    assert!(matches!(&e, Error::Transport(r) if r.is_timeout()));
}

#[tokio::test]
async fn json_body_is_sent_with_a_content_type() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/j"))
        .and(header("content-type", "application/json"))
        .and(wiremock::matchers::body_json(serde_json::json!({"a": 1})))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let mut r = RawRequest::new(Method::POST, "/j");
    r.body = Body::Json(serde_json::json!({"a": 1}));
    transport(&server.uri(), 0).send(&r).await.unwrap();
}

#[tokio::test]
async fn streams_a_request_body_once() {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path("/up"))
        .and(header("content-length", "5"))
        .and(wiremock::matchers::body_bytes(b"hello".to_vec()))
        .respond_with(ResponseTemplate::new(503).insert_header("Retry-After", "0"))
        .mount(&server)
        .await;
    let mut r = RawRequest::new(Method::PUT, "/up");
    r.body = Body::Stream(crate::http::StreamBody::new(std::io::Cursor::new(
        b"hello".to_vec(),
    )));
    r.headers
        .insert(reqwest::header::CONTENT_LENGTH, HeaderValue::from(5u64));
    let e = transport(&server.uri(), 3).send(&r).await.unwrap_err();
    assert_http(e, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn stops_following_endless_redirects() {
    let server = MockServer::start().await;
    Mock::given(path("/loop"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", "/loop"))
        .mount(&server)
        .await;
    let e = transport(&server.uri(), 0)
        .send(&RawRequest::new(Method::GET, "/loop"))
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Transport(_)));
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        MAX_REDIRECTS
    );
}
