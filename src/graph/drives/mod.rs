mod copy;
mod models;
mod operations;
mod sharing;

pub use copy::{CopyOperation, CopyProgress, CopyStatus};
pub use models::{
    ConflictBehavior, Drive, DriveDeltaPage, DriveItem, DriveItemUpdate, DriveItemVersion,
    ItemPreview, Thumbnail, ThumbnailSet,
};
pub(crate) use sharing::encode_share_url;
pub use sharing::{
    Invite, ItemPermissionRequest, ItemPermissionsRequest, LinkOptions, LinkScope, LinkType,
};

use std::sync::Arc;

use bytes::Bytes;
use reqwest::{
    Method,
    header::{CONTENT_RANGE, CONTENT_TYPE, HeaderValue},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncWrite;
use url::Url;

use crate::graph::*;
use crate::http::header_value;
use crate::{
    Error, Result,
    http::{Body, QueryOptions, RawRequest, Transport, encode_path, query::query_methods},
};

/// Largest payload sent with a single PUT; bigger files use an upload session.
const SIMPLE_UPLOAD_LIMIT: usize = 4 * 1024 * 1024;
/// Upload session chunk size (must be a multiple of 320 KiB).
const DEFAULT_CHUNK: usize = 320 * 1024 * 10;

/// A drive (document library or OneDrive).
#[derive(Debug, Clone)]
#[must_use = "builders do nothing until a request is sent"]
pub struct DriveRequest {
    t: Arc<Transport>,
    base: String,
    query: QueryOptions,
}

impl DriveRequest {
    pub(crate) fn new(t: Arc<Transport>, base: String) -> Self {
        Self {
            t,
            base,
            query: QueryOptions::new(),
        }
    }

    /// Fetches drive metadata.
    pub async fn get(&self) -> Result<Drive> {
        get_json(&self.t, &self.base, &self.query).await
    }

    /// The drive's root folder.
    pub fn root(&self) -> DriveItemRequest {
        DriveItemRequest::new(self.t.clone(), format!("{}/root", self.base))
    }

    /// An item by id.
    pub fn item(&self, id: &str) -> DriveItemRequest {
        DriveItemRequest::new(
            self.t.clone(),
            format!("{}/items/{}", self.base, encode_path(id)),
        )
    }

    /// Reads the items changed since `token` (everything when `None`), following paging links.
    ///
    /// The returned [`DriveDeltaPage::next_token`] resumes the query on the next call. An
    /// expired token is reported by the service as an HTTP error.
    pub async fn delta(&self, token: Option<&str>) -> Result<DriveDeltaPage> {
        let mut first = request_with(&format!("{}/root/delta", self.base), &self.query);
        if let Some(t) = token {
            first.query.push(("token".into(), t.to_owned()));
        }
        let mut out = DriveDeltaPage::default();
        let mut next = Some(first);
        while let Some(req) = next.take() {
            let doc: Value = self.t.send(&req).await?.json()?;
            if let Some(v) = doc.get("value") {
                out.items
                    .extend(serde_json::from_value::<Vec<DriveItem>>(v.clone())?);
            }
            if let Some(link) = doc.get("@odata.nextLink").and_then(Value::as_str) {
                next = Some(RawRequest::new(Method::GET, link));
            } else if let Some(link) = doc.get("@odata.deltaLink").and_then(Value::as_str) {
                out.next_token = Url::parse(link).ok().and_then(|u| {
                    u.query_pairs()
                        .find(|(k, _)| k == "token")
                        .map(|(_, v)| v.into_owned())
                });
            }
        }
        Ok(out)
    }

    /// An item by path relative to the drive root, e.g. `"Reports/q1.xlsx"`.
    pub fn path(&self, path: &str) -> DriveItemRequest {
        DriveItemRequest::new(
            self.t.clone(),
            format!(
                "{}/root:/{}:",
                self.base,
                encode_path(path.trim_matches('/'))
            ),
        )
    }
}
query_methods!(DriveRequest);

/// A file or folder in a drive.
#[derive(Debug, Clone)]
#[must_use = "builders do nothing until a request is sent"]
pub struct DriveItemRequest {
    t: Arc<Transport>,
    base: String,
    query: QueryOptions,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UploadSession {
    upload_url: String,
}

impl DriveItemRequest {
    pub(crate) fn new(t: Arc<Transport>, base: String) -> Self {
        Self {
            t,
            base,
            query: QueryOptions::new(),
        }
    }

    /// Fetches item metadata.
    pub async fn get(&self) -> Result<DriveItem> {
        get_json(&self.t, &self.base, &self.query).await
    }

    /// Lists the children of a folder.
    pub async fn children(&self) -> Result<Vec<DriveItem>> {
        pager(&self.t, &format!("{}/children", self.base), &self.query)
            .collect_all()
            .await
    }

    /// Downloads the file content.
    pub async fn download(&self) -> Result<Bytes> {
        Ok(self
            .t
            .send(&RawRequest::new(
                Method::GET,
                format!("{}/content", self.base),
            ))
            .await?
            .body)
    }

    /// Downloads the file content into `writer` as it arrives, returning the bytes written.
    ///
    /// Nothing is written when the service answers with an error status.
    pub async fn download_to<W: AsyncWrite + Unpin>(&self, writer: &mut W) -> Result<u64> {
        self.t
            .send_stream(&RawRequest::new(
                Method::GET,
                format!("{}/content", self.base),
            ))
            .await?
            .copy_to(writer)
            .await
    }

    /// Creates a child folder. Without `conflict` the service default (fail) applies.
    pub async fn create_folder(
        &self,
        name: &str,
        conflict: Option<ConflictBehavior>,
    ) -> Result<DriveItem> {
        let mut body = json!({ "name": name, "folder": {} });
        if let Some(c) = conflict {
            body["@microsoft.graph.conflictBehavior"] = c.as_str().into();
        }
        let mut req = RawRequest::new(Method::POST, format!("{}/children", self.base));
        req.body = Body::Json(body);
        self.t.send(&req).await?.json()
    }

    /// Renames, changes the description of, or moves the item, and returns the result.
    pub async fn update(&self, changes: &DriveItemUpdate) -> Result<DriveItem> {
        let mut req = RawRequest::new(Method::PATCH, self.base.as_str());
        req.body = Body::Json(changes.to_json());
        self.t.send(&req).await?.json()
    }

    /// Starts copying the item into folder `parent_id` of drive `drive_id`, optionally under a
    /// new name. The service copies asynchronously; use the returned handle to follow it.
    pub async fn copy(
        &self,
        drive_id: &str,
        parent_id: &str,
        name: Option<&str>,
    ) -> Result<CopyOperation> {
        let mut body = json!({ "parentReference": { "driveId": drive_id, "id": parent_id } });
        if let Some(n) = name {
            body["name"] = n.into();
        }
        let mut req = RawRequest::new(Method::POST, format!("{}/copy", self.base));
        req.body = Body::Json(body);
        let resp = self.t.send(&req).await?;
        let url = resp
            .headers
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| {
                Error::Config(
                    "the copy was accepted without a monitor URL (Location header)".into(),
                )
            })?;
        Ok(CopyOperation::new(self.t.clone(), url.to_owned()))
    }

    /// Lists the versions of the item across all pages.
    pub async fn versions(&self) -> Result<Vec<DriveItemVersion>> {
        pager(
            &self.t,
            &format!("{}/versions", self.base),
            &QueryOptions::new(),
        )
        .collect_all()
        .await
    }

    /// Restores a version, for example `"2.0"`.
    pub async fn restore_version(&self, version_id: &str) -> Result<()> {
        self.t
            .send(&RawRequest::new(
                Method::POST,
                format!(
                    "{}/versions/{}/restoreVersion",
                    self.base,
                    encode_path(version_id)
                ),
            ))
            .await?;
        Ok(())
    }

    /// Downloads the content of a version.
    pub async fn download_version(&self, version_id: &str) -> Result<Bytes> {
        Ok(self
            .t
            .send(&RawRequest::new(
                Method::GET,
                format!("{}/versions/{}/content", self.base, encode_path(version_id)),
            ))
            .await?
            .body)
    }

    /// Deletes the item.
    pub async fn delete(&self) -> Result<()> {
        self.t
            .send(&RawRequest::new(Method::DELETE, self.base.as_str()))
            .await?;
        Ok(())
    }

    /// Uploads (creating or replacing) the file at this path.
    ///
    /// Content up to 4 MiB is sent in one request; larger content uses a resumable session.
    pub async fn upload(&self, content: impl Into<Bytes>) -> Result<DriveItem> {
        let content = content.into();
        if content.len() <= SIMPLE_UPLOAD_LIMIT {
            let mut req = RawRequest::new(Method::PUT, format!("{}/content", self.base));
            req.headers.append(
                CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            );
            req.body = Body::Bytes(content);
            self.t.send(&req).await?.json()
        } else {
            self.upload_large(content, DEFAULT_CHUNK).await
        }
    }

    /// Uploads through a resumable session in chunks of `chunk_size` bytes.
    ///
    /// Graph requires chunk sizes to be a multiple of 320 KiB.
    pub async fn upload_large(&self, content: Bytes, chunk_size: usize) -> Result<DriveItem> {
        let chunk_size = chunk_size.max(1);
        let mut start_req =
            RawRequest::new(Method::POST, format!("{}/createUploadSession", self.base));
        start_req.body =
            Body::Json(json!({"item": {"@microsoft.graph.conflictBehavior": "replace"}}));
        let session: UploadSession = self.t.send(&start_req).await?.json()?;

        let total = content.len();
        let mut offset = 0;
        loop {
            let end = (offset + chunk_size).min(total);
            let mut req = RawRequest::new(Method::PUT, session.upload_url.as_str());
            req.anonymous = true;
            req.headers.append(
                CONTENT_RANGE,
                header_value(&format!(
                    "bytes {}-{}/{}",
                    offset,
                    end.saturating_sub(1),
                    total
                ))?,
            );
            req.body = Body::Bytes(content.slice(offset..end));
            let resp = self.t.send(&req).await?;
            offset = end;
            if offset >= total {
                return resp.json();
            }
        }
    }
}
query_methods!(DriveItemRequest);

#[cfg(test)]
mod tests;
