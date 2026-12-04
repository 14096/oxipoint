use crate::graph::testutil::client;
use serde_json::json;
use wiremock::{
    Mock, ResponseTemplate,
    matchers::{method, path, query_param},
};

#[tokio::test]
async fn chained_navigation_hits_expected_url() {
    let (c, s) = client().await;
    Mock::given(method("GET"))
        .and(path(
            "/sites/contoso.sharepoint.com:/sites/team/lists/L1/items",
        ))
        .and(query_param("$expand", "fields"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"value":[{"id":"1","fields":{"Title":"x"}}]})),
        )
        .mount(&s)
        .await;
    let items = c
        .sites()
        .by_path("contoso.sharepoint.com", "/sites/team/")
        .list("L1")
        .items()
        .expand("fields")
        .list()
        .await
        .unwrap();
    assert_eq!(items[0].fields.as_ref().unwrap()["Title"], "x");
}

#[tokio::test]
async fn site_root_and_search_and_lists() {
    let (c, s) = client().await;
    Mock::given(path("/sites/root"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"id":"r","displayName":"Root"})),
        )
        .mount(&s)
        .await;
    Mock::given(path("/sites"))
        .and(query_param("search", "team"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value":[{"id":"s1"}]})))
        .mount(&s)
        .await;
    Mock::given(path("/sites/s1/lists"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"value":[{"id":"l1","displayName":"Docs"}]})),
        )
        .mount(&s)
        .await;
    assert_eq!(
        c.sites()
            .root()
            .get()
            .await
            .unwrap()
            .display_name
            .as_deref(),
        Some("Root")
    );
    assert_eq!(c.sites().search("team").await.unwrap().len(), 1);
    assert_eq!(
        c.sites().by_id("s1").lists().list().await.unwrap()[0].id,
        "l1"
    );
}

#[tokio::test]
async fn subsites_list_pages_and_by_path() {
    let (c, s) = client().await;
    let next = format!("{}/sites/s1/sites?p=2", s.uri());
    Mock::given(path("/sites/s1/sites"))
        .and(query_param("p", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value":[{"id":"b"}]})))
        .mount(&s)
        .await;
    Mock::given(path("/sites/s1/sites"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"value":[{"id":"a"}],"@odata.nextLink":next})),
        )
        .mount(&s)
        .await;
    Mock::given(path("/sites/s1/sites/sub1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":"sub1"})))
        .mount(&s)
        .await;
    Mock::given(path("/sites/s1/getByPath(path='child')"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"id":"c","displayName":"Child"})),
        )
        .expect(1)
        .mount(&s)
        .await;
    let site = c.sites().by_id("s1");
    assert_eq!(site.sites().await.unwrap().len(), 2);
    assert_eq!(site.subsite("sub1").get().await.unwrap().id, "sub1");
    let child = site.site_by_path("/child/").get().await.unwrap();
    assert_eq!(child.display_name.as_deref(), Some("Child"));
}

#[tokio::test]
async fn followed_sites_and_analytics() {
    let (c, s) = client().await;
    Mock::given(path("/me/followedSites"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value":[{"id":"f1"}]})))
        .expect(1)
        .mount(&s)
        .await;
    Mock::given(path("/sites/s1/analytics/allTime"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"access":{"actionCount":10,"actorCount":4}})),
        )
        .expect(1)
        .mount(&s)
        .await;
    assert_eq!(c.followed_sites().await.unwrap()[0].id, "f1");
    let a = c.sites().by_id("s1").analytics().await.unwrap();
    assert_eq!(a.access.unwrap().actor_count, Some(4));
}
