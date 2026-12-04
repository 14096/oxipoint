use serde_json::{Value, json};
use wiremock::{
    Mock, ResponseTemplate,
    matchers::{header, method, path},
};

use super::*;
use crate::sharepoint::testutil::{client, client_retrying, mount_digest};

const MIME: &str = "multipart/mixed; boundary=batchresponse_1";

fn part(status: &str, headers: &str, body: &str) -> String {
    format!(
        "Content-Type: application/http\r\nContent-Transfer-Encoding: binary\r\n\r\nHTTP/1.1 {status}\r\n{headers}\r\n{body}\r\n"
    )
}

fn batch_response(parts: &[String]) -> String {
    let mut out = String::new();
    for p in parts {
        out.push_str("--batchresponse_1\r\n");
        out.push_str(p);
    }
    out.push_str("--batchresponse_1--\r\n");
    out
}

fn changeset_response(parts: &[String]) -> String {
    let mut out =
        String::from("Content-Type: multipart/mixed; boundary=changesetresponse_1\r\n\r\n");
    for p in parts {
        out.push_str("--changesetresponse_1\r\n");
        out.push_str(p);
    }
    out.push_str("--changesetresponse_1--\r\n");
    out
}

fn json_hdr() -> &'static str {
    "CONTENT-TYPE: application/json;odata=nometadata\r\n"
}

async fn mount_batch(s: &wiremock::MockServer, body: String) {
    Mock::given(method("POST"))
        .and(path("/_api/$batch"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body, MIME))
        .expect(1)
        .mount(s)
        .await;
}

fn get(p: &str) -> SharePointBatchRequest {
    SharePointBatchRequest::new(Method::GET, p)
}

fn post(p: &str, body: Value) -> SharePointBatchRequest {
    SharePointBatchRequest::new(Method::POST, p)
        .json(&body)
        .unwrap()
}

#[tokio::test]
async fn read_batch_is_one_multipart_post_without_a_digest() {
    let (c, s) = client().await;
    mount_digest(&s, 0).await;
    mount_batch(
        &s,
        batch_response(&[
            part("200 OK", json_hdr(), r#"{"value":"Team"}"#),
            part("200 OK", json_hdr(), r#"{"value":"en-US"}"#),
            part("200 OK", json_hdr(), r#"{"Id":1}"#),
        ]),
    )
    .await;
    let mut b = c.batch();
    b.add(get("/web/title")).unwrap();
    b.add(get("/web/language")).unwrap();
    b.add(get("/web/currentuser")).unwrap();
    let r = b.send().await.unwrap();
    assert_eq!(r.len(), 3);
    assert_eq!(r[0].json::<Value>().unwrap()["value"], "Team");
    assert_eq!(r[2].json::<Value>().unwrap()["Id"], 1);

    let reqs = s.received_requests().await.unwrap();
    let sent = &reqs[0];
    let ct = sent.headers.get("content-type").unwrap().to_str().unwrap();
    assert!(ct.starts_with("multipart/mixed; boundary=batch_"));
    let body = String::from_utf8(sent.body.clone()).unwrap();
    for p in ["/web/title", "/web/language", "/web/currentuser"] {
        assert!(
            body.contains(&format!("GET {}/_api{p} HTTP/1.1\r\n", s.uri())),
            "{body}"
        );
    }
    assert!(!body.contains("X-RequestDigest"));
    assert!(body.trim_end().ends_with("--"));
}

#[tokio::test]
async fn writes_in_a_batch_carry_the_digest() {
    let (c, s) = client().await;
    mount_digest(&s, 1).await;
    Mock::given(method("POST"))
        .and(path("/_api/$batch"))
        .and(header("x-requestdigest", "DIGEST"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            batch_response(&[part("201 Created", json_hdr(), r#"{"Id":5}"#)]),
            MIME,
        ))
        .expect(1)
        .mount(&s)
        .await;
    let mut b = c.batch();
    b.add(post(
        "/web/lists/getbytitle('T')/items",
        json!({"Title":"x"}),
    ))
    .unwrap();
    let r = b.send().await.unwrap();
    assert_eq!(r[0].status, reqwest::StatusCode::CREATED);
    let reqs = s.received_requests().await.unwrap();
    let body = String::from_utf8(reqs.last().unwrap().body.clone()).unwrap();
    assert!(body.contains("X-RequestDigest: DIGEST\r\n"));
    assert!(body.contains(r#"{"Title":"x"}"#));
    assert!(body.contains("Content-Type: application/json;odata=nometadata"));
}

#[tokio::test]
async fn mixed_outcomes_do_not_fail_the_batch() {
    let (c, s) = client().await;
    mount_batch(
        &s,
        batch_response(&[
            part("200 OK", json_hdr(), r#"{"value":"ok"}"#),
            part(
                "404 Not Found",
                json_hdr(),
                r#"{"odata.error":{"code":"-2147024809, System.ArgumentException","message":{"lang":"en-US","value":"List does not exist"}}}"#,
            ),
        ]),
    )
    .await;
    let mut b = c.batch();
    b.add(get("/web/title")).unwrap();
    b.add(get("/web/lists/getbytitle('Nope')")).unwrap();
    let r = b.send().await.unwrap();
    assert!(r[0].is_success());
    let e = r[1].error().unwrap();
    assert_eq!(e.status(), Some(reqwest::StatusCode::NOT_FOUND));
    assert!(e.to_string().contains("List does not exist"));
}

#[tokio::test]
async fn an_unexpected_number_of_parts_is_a_deserialization_error() {
    let (c, s) = client().await;
    mount_batch(
        &s,
        batch_response(&[
            part("200 OK", json_hdr(), r#"{}"#),
            part("200 OK", json_hdr(), r#"{}"#),
        ]),
    )
    .await;
    let mut b = c.batch();
    for _ in 0..3 {
        b.add(get("/web/title")).unwrap();
    }
    assert!(matches!(b.send().await, Err(Error::Deserialize(_))));
}

#[tokio::test]
async fn a_non_multipart_answer_is_a_deserialization_error() {
    let (c, s) = client().await;
    Mock::given(path("/_api/$batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value":1})))
        .mount(&s)
        .await;
    let mut b = c.batch();
    b.add(get("/web/title")).unwrap();
    assert!(matches!(b.send().await, Err(Error::Deserialize(_))));
}

#[tokio::test]
async fn a_successful_changeset_returns_one_result_per_write() {
    let (c, s) = client().await;
    mount_digest(&s, 1).await;
    mount_batch(
        &s,
        batch_response(&[
            part("200 OK", json_hdr(), r#"{"value":"Team"}"#),
            changeset_response(&[
                part("201 Created", json_hdr(), r#"{"Id":1}"#),
                part("201 Created", json_hdr(), r#"{"Id":2}"#),
            ]),
        ]),
    )
    .await;
    let mut b = c.batch();
    b.add(get("/web/title")).unwrap();
    let idx = b
        .add_changeset([
            post("/web/lists/getbytitle('T')/items", json!({"Title":"a"})),
            post("/web/lists/getbytitle('T')/items", json!({"Title":"b"})),
        ])
        .unwrap();
    assert_eq!(idx, [1, 2]);
    let r = b.send().await.unwrap();
    assert_eq!(r.len(), 3);
    assert_eq!(r[1].json::<Value>().unwrap()["Id"], 1);
    assert_eq!(r[2].json::<Value>().unwrap()["Id"], 2);
    let reqs = s.received_requests().await.unwrap();
    let body = String::from_utf8(reqs.last().unwrap().body.clone()).unwrap();
    assert!(body.contains("boundary=\"changeset_"));
    assert_eq!(body.matches("POST ").count(), 2);
}

#[tokio::test]
async fn a_failing_changeset_fails_every_request_in_it() {
    let (c, s) = client().await;
    mount_digest(&s, 1).await;
    mount_batch(
        &s,
        batch_response(&[changeset_response(&[part(
            "400 Bad Request",
            json_hdr(),
            r#"{"odata.error":{"code":"-1, Bad","message":{"value":"second failed"}}}"#,
        )])]),
    )
    .await;
    let mut b = c.batch();
    b.add_changeset([
        post("/web/lists/getbytitle('T')/items", json!({"Title":"a"})),
        post("/web/lists/getbytitle('T')/items", json!({"Title":"b"})),
    ])
    .unwrap();
    let r = b.send().await.unwrap();
    assert_eq!(r.len(), 2);
    assert!(
        r.iter()
            .all(|x| x.status == reqwest::StatusCode::BAD_REQUEST)
    );
    assert!(r[0].error().unwrap().to_string().contains("second failed"));
}

#[tokio::test]
async fn reads_cannot_join_a_changeset_and_absolute_paths_are_refused() {
    let (c, s) = client().await;
    let mut b = c.batch();
    assert!(matches!(
        b.add_changeset([get("/web/title")]),
        Err(Error::Config(_))
    ));
    assert!(matches!(
        b.add(get("https://evil.example.org/_api/web")),
        Err(Error::Config(_))
    ));
    assert!(b.is_empty());
    assert!(b.send().await.unwrap().is_empty());
    assert!(s.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_throttled_batch_call_is_retried() {
    let (c, s) = client_retrying().await;
    Mock::given(path("/_api/$batch"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
        .up_to_n_times(1)
        .mount(&s)
        .await;
    Mock::given(path("/_api/$batch"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            batch_response(&[part("200 OK", json_hdr(), r#"{"value":"Team"}"#)]),
            MIME,
        ))
        .mount(&s)
        .await;
    let mut b = c.batch();
    b.add(get("/web/title")).unwrap();
    let r = b.send().await.unwrap();
    assert_eq!(r[0].json::<Value>().unwrap()["value"], "Team");
    assert_eq!(s.received_requests().await.unwrap().len(), 2);
}

#[test]
fn parses_headers_and_bodies_of_a_golden_response() {
    let text = "--b\r\nContent-Type: application/http\r\nContent-Transfer-Encoding: binary\r\n\r\nHTTP/1.1 200 OK\r\nCONTENT-TYPE: application/json;odata=nometadata\r\nETag: \"1\"\r\n\r\n{\"a\":\"line1\\nline2\"}\r\n--b\r\nContent-Type: application/http\r\nContent-Transfer-Encoding: binary\r\n\r\nHTTP/1.1 204 No Content\r\n\r\n\r\n--b--\r\n";
    let parts = parse_multipart(text, "b").unwrap();
    assert_eq!(parts.len(), 2);
    let Part::Single(first) = &parts[0] else {
        panic!()
    };
    assert_eq!(first.status, reqwest::StatusCode::OK);
    assert_eq!(first.headers.get("etag").unwrap(), "\"1\"");
    assert_eq!(first.json::<Value>().unwrap()["a"], "line1\nline2");
    let Part::Single(second) = &parts[1] else {
        panic!()
    };
    assert_eq!(
        (second.status, second.body.len()),
        (reqwest::StatusCode::NO_CONTENT, 0)
    );
}
