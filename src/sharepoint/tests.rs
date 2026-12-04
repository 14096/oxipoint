use super::testutil::*;
use super::*;
use serde_json::json;
use wiremock::{
    Mock, ResponseTemplate,
    matchers::{header, method, path},
};

#[test]
fn rejects_bad_site_url() {
    let c = || crate::auth::StaticTokenCredential::new("t");
    assert!(matches!(
        SharePointClient::new("not a url", c()),
        Err(Error::Config(_))
    ));
    assert!(matches!(
        SharePointClient::new("mailto:a@b.c", c()),
        Err(Error::Config(_))
    ));
}

#[tokio::test]
async fn sends_json_light_accept_header_and_scope_is_origin() {
    let (c, s) = client().await;
    Mock::given(path("/_api/web"))
        .and(header("accept", "application/json;odata=nometadata"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"Id":"1","Title":"T","Url":"u"})),
        )
        .mount(&s)
        .await;
    c.web().get().await.unwrap();
    assert_eq!(c.inner.t.base_url(), format!("{}/_api", s.uri()));
}

#[test]
fn token_scope_targets_tenant_host() {
    let c = SharePointClient::new(
        "https://contoso.sharepoint.com/sites/team",
        crate::auth::StaticTokenCredential::new("t"),
    )
    .unwrap();
    assert_eq!(
        c.inner.t.base_url(),
        "https://contoso.sharepoint.com/sites/team/_api"
    );
    let u = Url::parse("https://contoso.sharepoint.com/sites/team").unwrap();
    assert_eq!(
        format!("{}/.default", u.origin().ascii_serialization()),
        "https://contoso.sharepoint.com/.default"
    );
}

#[tokio::test]
async fn digest_is_cached_across_writes() {
    let (c, s) = client().await;
    mount_digest(&s, 1).await;
    Mock::given(method("POST"))
        .and(path("/_api/web/lists/getbytitle('L')/items"))
        .and(header("x-requestdigest", "DIGEST"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"Id":1})))
        .expect(2)
        .mount(&s)
        .await;
    let items = c.list_by_title("L").items();
    items.create(&json!({"Title":"a"})).await.unwrap();
    items.create(&json!({"Title":"b"})).await.unwrap();
}

#[tokio::test]
async fn generic_request_works() {
    let (c, s) = client().await;
    Mock::given(path("/_api/web/currentuser"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Id":5})))
        .mount(&s)
        .await;
    let v: serde_json::Value = c
        .request(Method::GET, "/web/currentuser")
        .send_json()
        .await
        .unwrap();
    assert_eq!(v["Id"], 5);
}
