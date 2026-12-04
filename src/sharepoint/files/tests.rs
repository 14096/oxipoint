use super::*;
use crate::sharepoint::testutil::{client, mock_get, mock_write, mount_digest};
use bytes::Bytes;
use serde_json::json;
use wiremock::{
    Mock, ResponseTemplate,
    matchers::{body_bytes, header, method, path, query_param},
};

#[tokio::test]
async fn download_file() {
    let (c, s) = client().await;
    Mock::given(path(
        "/_api/web/GetFileByServerRelativePath(decodedurl='/sites/t/Docs/a.txt')/$value",
    ))
    .respond_with(ResponseTemplate::new(200).set_body_bytes("data"))
    .mount(&s)
    .await;
    assert_eq!(
        c.file("/sites/t/Docs/a.txt").download().await.unwrap(),
        Bytes::from("data")
    );
}

#[tokio::test]
async fn special_characters_are_escaped() {
    let (c, s) = client().await;
    Mock::given(path("/_api/web/GetFileByServerRelativePath(decodedurl='/sites/t/My%20Docs/it%27%27s%20%231.txt')"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Name":"it's #1.txt","ServerRelativeUrl":"/x","Length":"12"})))
        .mount(&s)
        .await;
    let f = c.file("/sites/t/My Docs/it's #1.txt").get().await.unwrap();
    assert_eq!(f.length.as_deref(), Some("12"));
}

#[tokio::test]
async fn list_folder_contents() {
    let (c, s) = client().await;
    Mock::given(path(
        "/_api/web/GetFolderByServerRelativePath(decodedurl='/sites/t/Docs')/Folders",
    ))
    .respond_with(
        ResponseTemplate::new(200).set_body_json(
            json!({"value":[{"Name":"sub","ServerRelativeUrl":"/sites/t/Docs/sub"}]}),
        ),
    )
    .mount(&s)
    .await;
    Mock::given(path(
        "/_api/web/GetFolderByServerRelativePath(decodedurl='/sites/t/Docs')/Files",
    ))
    .respond_with(ResponseTemplate::new(200).set_body_json(
        json!({"value":[{"Name":"a.txt","ServerRelativeUrl":"/sites/t/Docs/a.txt"}]}),
    ))
    .mount(&s)
    .await;
    let f = c.folder("/sites/t/Docs");
    assert_eq!(f.folders().await.unwrap()[0].name, "sub");
    assert_eq!(f.files().await.unwrap()[0].name, "a.txt");
}

#[tokio::test]
async fn upload_and_create_folder_use_digest() {
    let (c, s) = client().await;
    mount_digest(&s, 1).await;
    Mock::given(method("POST"))
        .and(path("/_api/web/GetFolderByServerRelativePath(decodedurl='/sites/t/Docs')/Files/add(url='n%201.txt',overwrite=true)"))
        .and(header("x-requestdigest", "DIGEST"))
        .and(body_bytes("hi"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Name":"n 1.txt","ServerRelativeUrl":"/sites/t/Docs/n 1.txt"})))
        .expect(1)
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path("/_api/web/folders"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"Name":"new","ServerRelativeUrl":"/sites/t/Docs/new"})),
        )
        .expect(1)
        .mount(&s)
        .await;
    let docs = c.folder("/sites/t/Docs");
    assert_eq!(
        docs.upload("n 1.txt", "hi", true).await.unwrap().name,
        "n 1.txt"
    );
    assert_eq!(
        c.folder("/sites/t/Docs/new").create().await.unwrap().name,
        "new"
    );
}

#[tokio::test]
async fn delete_file_uses_tunnel() {
    let (c, s) = client().await;
    mount_digest(&s, 1).await;
    Mock::given(method("POST"))
        .and(header("x-http-method", "DELETE"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&s)
        .await;
    c.file("/sites/t/Docs/a.txt").delete().await.unwrap();
}

const FILE: &str = "/_api/web/GetFileByServerRelativePath(decodedurl='/sites/t/Docs/a.txt')";
const FOLDER: &str = "/_api/web/GetFolderByServerRelativePath(decodedurl='/sites/t/Docs')";

#[tokio::test]
async fn copy_move_and_rename_files() {
    let (c, s) = client().await;
    mount_digest(&s, 1).await;
    mock_write(
        &s,
        &format!("{FILE}/copyTo(strnewurl='/sites/t/Archive/a.txt',boverwrite=false)"),
        None,
        None,
        json!(null),
    )
    .await;
    mock_write(
        &s,
        &format!("{FILE}/moveTo(newurl='/sites/t/Archive/a.txt',flags=1)"),
        None,
        None,
        json!(null),
    )
    .await;
    mock_write(
        &s,
        "/_api/web/GetFileByServerRelativePath(decodedurl='/sites/t/Docs/it%27%27s%20%231.txt')/moveTo(newurl='/sites/t/Docs/b%20c.txt',flags=0)",
        None,
        None,
        json!(null),
    )
    .await;
    let f = c.file("/sites/t/Docs/a.txt");
    f.copy_to("/sites/t/Archive/a.txt", false).await.unwrap();
    f.move_to("/sites/t/Archive/a.txt", true).await.unwrap();
    c.file("/sites/t/Docs/it's #1.txt")
        .rename("b c.txt")
        .await
        .unwrap();
}

#[tokio::test]
async fn copy_onto_existing_file_fails_with_the_service_error() {
    let (c, s) = client().await;
    mount_digest(&s, 1).await;
    Mock::given(method("POST"))
        .and(path(format!(
            "{FILE}/copyTo(strnewurl='/sites/t/Archive/a.txt',boverwrite=false)"
        )))
        .respond_with(ResponseTemplate::new(500).set_body_json(json!({
            "odata.error": {"code":"-2130575257, Microsoft.SharePoint.SPException",
                            "message":{"value":"already exists"}}
        })))
        .mount(&s)
        .await;
    let e = c
        .file("/sites/t/Docs/a.txt")
        .copy_to("/sites/t/Archive/a.txt", false)
        .await
        .unwrap_err();
    assert_eq!(e.status(), Some(reqwest::StatusCode::INTERNAL_SERVER_ERROR));
}

#[tokio::test]
async fn folder_delete_recycle_move_rename_and_copy() {
    let (c, s) = client().await;
    mount_digest(&s, 1).await;
    mock_write(&s, FOLDER, Some("DELETE"), None, json!(null)).await;
    mock_write(
        &s,
        &format!("{FOLDER}/Recycle"),
        None,
        None,
        json!({"value":"6b1c5b14-0000-0000-0000-000000000001"}),
    )
    .await;
    mock_write(
        &s,
        &format!("{FOLDER}/MoveTo(newurl='/sites/t/Archive/Docs')"),
        None,
        None,
        json!(null),
    )
    .await;
    mock_write(
        &s,
        &format!("{FOLDER}/MoveTo(newurl='/sites/t/New%20name')"),
        None,
        None,
        json!(null),
    )
    .await;
    let origin = s.uri();
    Mock::given(method("POST"))
        .and(path("/_api/SP.MoveCopyUtil.CopyFolderByPath"))
        .and(header("x-requestdigest", "DIGEST"))
        .and(wiremock::matchers::body_partial_json(json!({
            "srcPath": {"DecodedUrl": format!("{origin}/sites/t/Docs")},
            "destPath": {"DecodedUrl": format!("{origin}/sites/t/Copy")},
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value":null})))
        .expect(1)
        .mount(&s)
        .await;
    let f = c.folder("/sites/t/Docs");
    assert_eq!(
        f.recycle().await.unwrap(),
        "6b1c5b14-0000-0000-0000-000000000001"
    );
    f.move_to("/sites/t/Archive/Docs").await.unwrap();
    f.rename("New name").await.unwrap();
    f.copy_to("/sites/t/Copy").await.unwrap();
    f.delete().await.unwrap();
}

async fn mount_tree(s: &wiremock::MockServer, forms: bool) {
    let get = |p: String, v: serde_json::Value| async move {
        Mock::given(method("GET"))
            .and(path(p))
            .respond_with(ResponseTemplate::new(200).set_body_json(v))
            .mount(s)
            .await;
    };
    let f = |n: &str, u: &str| json!({"Name": n, "ServerRelativeUrl": u});
    let root = "/_api/web/GetFolderByServerRelativePath(decodedurl='/sites/t/Docs')";
    let a = "/_api/web/GetFolderByServerRelativePath(decodedurl='/sites/t/Docs/A')";
    let b = "/_api/web/GetFolderByServerRelativePath(decodedurl='/sites/t/Docs/A/B')";
    get(
        format!("{root}/Folders"),
        json!({"value":[f("Forms","/sites/t/Docs/Forms"), f("A","/sites/t/Docs/A")]}),
    )
    .await;
    get(
        format!("{root}/Files"),
        json!({"value":[f("r.txt","/sites/t/Docs/r.txt")]}),
    )
    .await;
    get(
        format!("{a}/Folders"),
        json!({"value":[f("B","/sites/t/Docs/A/B")]}),
    )
    .await;
    get(
        format!("{a}/Files"),
        json!({"value":[f("a1.txt","/sites/t/Docs/A/a1.txt")]}),
    )
    .await;
    get(format!("{b}/Folders"), json!({"value":[]})).await;
    get(
        format!("{b}/Files"),
        json!({"value":[f("b.txt","/sites/t/Docs/A/B/b.txt")]}),
    )
    .await;
    if forms {
        let fm = "/_api/web/GetFolderByServerRelativePath(decodedurl='/sites/t/Docs/Forms')";
        get(format!("{fm}/Folders"), json!({"value":[]})).await;
        get(
            format!("{fm}/Files"),
            json!({"value":[f("x.aspx","/sites/t/Docs/Forms/x.aspx")]}),
        )
        .await;
    }
}

#[tokio::test]
async fn recursive_listing_walks_nested_folders_and_skips_forms() {
    let (c, s) = client().await;
    mount_tree(&s, false).await;
    let mut urls: Vec<String> = c
        .folder("/sites/t/Docs")
        .list_recursive(false)
        .await
        .unwrap()
        .iter()
        .map(|e| e.server_relative_url().to_owned())
        .collect();
    urls.sort();
    assert_eq!(
        urls,
        [
            "/sites/t/Docs/A",
            "/sites/t/Docs/A/B",
            "/sites/t/Docs/A/B/b.txt",
            "/sites/t/Docs/A/a1.txt",
            "/sites/t/Docs/r.txt",
        ]
    );
}

#[tokio::test]
async fn recursive_listing_can_include_the_forms_folder() {
    let (c, s) = client().await;
    mount_tree(&s, true).await;
    let all = c
        .folder("/sites/t/Docs")
        .list_recursive(true)
        .await
        .unwrap();
    assert!(
        all.iter()
            .any(|e| e.server_relative_url() == "/sites/t/Docs/Forms/x.aspx")
    );
}

#[tokio::test]
async fn checkout_checkin_and_publishing() {
    let (c, s) = client().await;
    mount_digest(&s, 1).await;
    for tail in [
        "checkout",
        "checkin(comment='done',checkintype=1)",
        "checkin(comment='wip',checkintype=0)",
        "undocheckout",
        "publish(comment='ship')",
        "unpublish(comment='pull')",
        "approve(comment='ok')",
        "deny(comment='no')",
    ] {
        mock_write(&s, &format!("{FILE}/{tail}"), None, None, json!(null)).await;
    }
    let f = c.file("/sites/t/Docs/a.txt");
    f.checkout().await.unwrap();
    f.checkin("done", CheckInKind::Major).await.unwrap();
    f.checkin("wip", CheckInKind::Minor).await.unwrap();
    f.undo_checkout().await.unwrap();
    f.publish("ship").await.unwrap();
    f.unpublish("pull").await.unwrap();
    f.approve("ok").await.unwrap();
    f.deny("no").await.unwrap();
}

#[tokio::test]
async fn file_versions() {
    let (c, s) = client().await;
    mount_digest(&s, 1).await;
    mock_get(
        &s,
        &format!("{FILE}/Versions"),
        json!({"value":[
            {"ID":512,"VersionLabel":"1.0","Size":3,"IsCurrentVersion":false,"Url":"_vti_history/512/a.txt"},
            {"ID":1024,"VersionLabel":"2.0","IsCurrentVersion":true}
        ]}),
    )
    .await;
    mock_get(
        &s,
        &format!("{FILE}/Versions(512)"),
        json!({"ID":512,"VersionLabel":"1.0","CheckInComment":"first"}),
    )
    .await;
    Mock::given(path(format!("{FILE}/Versions(512)/$value")))
        .respond_with(ResponseTemplate::new(200).set_body_bytes("old"))
        .mount(&s)
        .await;
    mock_write(
        &s,
        &format!("{FILE}/Versions/restoreByLabel(versionlabel='2.0')"),
        None,
        None,
        json!(null),
    )
    .await;
    mock_write(
        &s,
        &format!("{FILE}/Versions/deleteByLabel(versionlabel='1.0')"),
        None,
        None,
        json!(null),
    )
    .await;
    let f = c.file("/sites/t/Docs/a.txt");
    let v = f.versions().await.unwrap();
    assert_eq!((v.len(), v[1].is_current_version), (2, Some(true)));
    assert_eq!(v[0].version_label.as_deref(), Some("1.0"));
    assert_eq!(
        f.version(512).await.unwrap().check_in_comment.as_deref(),
        Some("first")
    );
    assert_eq!(f.download_version(512).await.unwrap(), Bytes::from("old"));
    f.restore_version("2.0").await.unwrap();
    f.delete_version("1.0").await.unwrap();
}

#[tokio::test]
async fn file_properties_through_expand() {
    let (c, s) = client().await;
    Mock::given(path(FILE))
        .and(query_param(
            "$expand",
            "ListItemAllFields,Author,CheckedOutByUser",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "Name":"a.txt","ServerRelativeUrl":"/sites/t/Docs/a.txt","CheckInComment":"v1",
            "ListItemAllFields":{"Id":7,"Title":"T"},
            "Author":{"Id":3,"Title":"Ann"},
            "CheckedOutByUser":{"Id":4,"Title":"Bob"}
        })))
        .mount(&s)
        .await;
    let f = c
        .file("/sites/t/Docs/a.txt")
        .expand("ListItemAllFields,Author,CheckedOutByUser")
        .get()
        .await
        .unwrap();
    assert_eq!(f.list_item.unwrap()["Title"], "T");
    assert_eq!(f.author.unwrap().title.as_deref(), Some("Ann"));
    assert_eq!(f.checked_out_by_user.unwrap().id, 4);
    assert_eq!(f.check_in_comment.as_deref(), Some("v1"));
    assert!(f.modified_by.is_none());
}

#[tokio::test]
async fn download_to_streams_and_writes_nothing_on_error() {
    let (c, s) = client().await;
    let data = vec![9u8; 600_000];
    Mock::given(path(format!("{FILE}/$value")))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(data.clone()))
        .mount(&s)
        .await;
    Mock::given(path(
        "/_api/web/GetFileByServerRelativePath(decodedurl='/sites/t/Docs/gone.txt')/$value",
    ))
    .respond_with(ResponseTemplate::new(404))
    .mount(&s)
    .await;
    let mut out = Vec::new();
    let n = c
        .file("/sites/t/Docs/a.txt")
        .download_to(&mut out)
        .await
        .unwrap();
    assert_eq!((n, out), (600_000, data));
    let mut empty = Vec::new();
    let e = c
        .file("/sites/t/Docs/gone.txt")
        .download_to(&mut empty)
        .await
        .unwrap_err();
    assert_eq!(e.status(), Some(reqwest::StatusCode::NOT_FOUND));
    assert!(empty.is_empty());
}
