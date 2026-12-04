use serde_json::json;
use wiremock::{
    Mock, ResponseTemplate,
    matchers::{body_json, method, path},
};

use super::*;
use crate::graph::testutil::client;

#[tokio::test]
async fn anonymous_view_link() {
    let (c, s) = client().await;
    Mock::given(method("POST"))
        .and(path("/drives/d/items/i/createLink"))
        .and(body_json(json!({"type":"view","scope":"anonymous"})))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "id":"p1","roles":["read"],
            "link":{"type":"view","scope":"anonymous","webUrl":"https://x.sharepoint.com/:b:/s/t/abc"}
        })))
        .expect(1)
        .mount(&s)
        .await;
    let p = c
        .drive("d")
        .item("i")
        .create_link(&LinkOptions::new(LinkType::View).scope(LinkScope::Anonymous))
        .await
        .unwrap();
    assert_eq!(p.id, "p1");
    assert_eq!(p.link_url(), Some("https://x.sharepoint.com/:b:/s/t/abc"));
    assert_eq!(
        (p.link_type(), p.link_scope()),
        (Some("view"), Some("anonymous"))
    );
}

#[tokio::test]
async fn link_with_expiration_and_password() {
    let (c, s) = client().await;
    Mock::given(path("/drives/d/items/i/createLink"))
        .and(body_json(json!({
            "type":"edit","scope":"organization","expirationDateTime":"2030-01-01T00:00:00Z",
            "password":"pw","retainInheritedPermissions":false
        })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"id":"p2","hasPassword":true})),
        )
        .expect(1)
        .mount(&s)
        .await;
    let p = c
        .drive("d")
        .item("i")
        .create_link(
            &LinkOptions::new(LinkType::Edit)
                .scope(LinkScope::Organization)
                .expires("2030-01-01T00:00:00Z")
                .password("pw")
                .retain_inherited_permissions(false),
        )
        .await
        .unwrap();
    assert_eq!(p.has_password, Some(true));
}

#[tokio::test]
async fn a_disabled_scope_is_a_403() {
    let (c, s) = client().await;
    Mock::given(path("/drives/d/items/i/createLink"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "error":{"code":"accessDenied","message":"Anonymous links are disabled"}
        })))
        .mount(&s)
        .await;
    let e = c
        .drive("d")
        .item("i")
        .create_link(&LinkOptions::new(LinkType::View).scope(LinkScope::Anonymous))
        .await
        .unwrap_err();
    assert_eq!(e.status(), Some(reqwest::StatusCode::FORBIDDEN));
}

#[tokio::test]
async fn invite_by_email_and_without_the_email() {
    let (c, s) = client().await;
    Mock::given(method("POST"))
        .and(path("/drives/d/items/i/invite"))
        .and(body_json(json!({
            "recipients":[{"email":"a@contoso.com"}],"roles":["read"],
            "requireSignIn":true,"sendInvitation":true
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "value":[{"id":"p3","roles":["read"],"grantedToV2":{"user":{"displayName":"A"}}}]
        })))
        .expect(1)
        .mount(&s)
        .await;
    Mock::given(path("/drives/d/items/j/invite"))
        .and(body_json(json!({
            "recipients":[{"objectId":"u1"}],"roles":["write"],"message":"hi",
            "requireSignIn":false,"sendInvitation":false
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value":[]})))
        .expect(1)
        .mount(&s)
        .await;
    let created = c
        .drive("d")
        .item("i")
        .invite(&Invite::new(["read"]).email("a@contoso.com"))
        .await
        .unwrap();
    assert_eq!(created[0].id, "p3");
    c.drive("d")
        .item("j")
        .invite(
            &Invite::new(["write"])
                .object_id("u1")
                .message("hi")
                .require_sign_in(false)
                .send_invitation(false),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn list_update_and_revoke_permissions() {
    let (c, s) = client().await;
    Mock::given(method("GET"))
        .and(path("/drives/d/items/i/permissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "value":[{"id":"p1","roles":["read"]},{"id":"p2","roles":["write"]}],
            "@odata.nextLink": format!("{}/drives/d/items/i/permissions?page=2", s.uri())
        })))
        .up_to_n_times(1)
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path("/drives/d/items/i/permissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value":[{"id":"p3"}]})))
        .mount(&s)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/drives/d/items/i/permissions/p1"))
        .and(body_json(json!({"roles":["write"]})))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"id":"p1","roles":["write"]})),
        )
        .expect(1)
        .mount(&s)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/drives/d/items/i/permissions/p2"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&s)
        .await;
    let item = c.drive("d").item("i");
    assert_eq!(item.permissions().list().await.unwrap().len(), 3);
    let p = item.permission("p1").update_roles(["write"]).await.unwrap();
    assert_eq!(p.roles, ["write"]);
    item.permission("p2").delete().await.unwrap();
}

#[test]
fn share_ids_match_the_documented_encoding() {
    assert_eq!(
        encode_share_url("https://onedrive.live.com/redir?resid=1231244193912!12&authkey=!1243234"),
        "u!aHR0cHM6Ly9vbmVkcml2ZS5saXZlLmNvbS9yZWRpcj9yZXNpZD0xMjMxMjQ0MTkzOTEyITEyJmF1dGhrZXk9ITEyNDMyMzQ"
    );
}

#[tokio::test]
async fn resolves_a_sharing_url_and_reports_an_unresolvable_one() {
    let (c, s) = client().await;
    let url = "https://contoso.sharepoint.com/:x:/s/t/abc";
    let id = encode_share_url(url);
    Mock::given(method("GET"))
        .and(path(format!("/shares/{id}/driveItem")))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"id":"i9","name":"book.xlsx"})),
        )
        .expect(1)
        .mount(&s)
        .await;
    let item = c.shared_item(url).get().await.unwrap();
    assert_eq!(item.name.as_deref(), Some("book.xlsx"));

    let e = c
        .shared_item("https://contoso.sharepoint.com/nope")
        .get()
        .await
        .unwrap_err();
    assert_eq!(e.status(), Some(reqwest::StatusCode::NOT_FOUND));
}
