mod models;

pub use models::{CheckInKind, FileInfo, FileVersion, FolderEntry, FolderInfo};

use std::{collections::VecDeque, sync::Arc};

use bytes::Bytes;
use reqwest::{
    Method,
    header::{CONTENT_TYPE, HeaderValue},
};
use serde_json::{Value, json};
use tokio::io::AsyncWrite;
use url::Url;

use super::Inner;
use crate::http::odata::escape_path;
use crate::{
    Error, Result,
    http::{Body, Pager, QueryOptions, RawRequest, query::query_methods},
};

/// Returns the folder part of a server-relative URL (`/a/b/c.txt` gives `/a/b`).
fn parent_of(url: &str) -> &str {
    url.trim_end_matches('/')
        .rsplit_once('/')
        .map(|(p, _)| p)
        .unwrap_or("")
}

/// Extracts the string a SharePoint action returns, in light (`value`) or verbose
/// (`d.<name>`) format.
fn action_string(doc: &Value, verbose_name: &str) -> Option<String> {
    doc.get("value")
        .or_else(|| doc.pointer(&format!("/d/{verbose_name}")))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// A folder identified by server-relative URL.
#[derive(Debug, Clone)]
#[must_use = "builders do nothing until a request is sent"]
pub struct FolderRequest {
    inner: Arc<Inner>,
    url: String,
    base: String,
    query: QueryOptions,
}

impl FolderRequest {
    pub(crate) fn new(inner: Arc<Inner>, server_relative_url: &str) -> Self {
        let base = format!(
            "/web/GetFolderByServerRelativePath(decodedurl='{}')",
            escape_path(server_relative_url)
        );
        Self {
            inner,
            url: server_relative_url.to_owned(),
            base,
            query: QueryOptions::new(),
        }
    }

    fn get_req(&self, path: &str) -> RawRequest {
        let mut r = RawRequest::new(Method::GET, path);
        r.query = self.query.pairs().to_vec();
        r
    }

    /// Fetches folder properties.
    pub async fn get(&self) -> Result<FolderInfo> {
        self.inner.t.send(&self.get_req(&self.base)).await?.json()
    }

    /// Lists sub-folders.
    pub async fn folders(&self) -> Result<Vec<FolderInfo>> {
        Pager::new(
            self.inner.t.clone(),
            self.get_req(&format!("{}/Folders", self.base)),
        )
        .collect_all()
        .await
    }

    /// Lists files.
    pub async fn files(&self) -> Result<Vec<FileInfo>> {
        Pager::new(
            self.inner.t.clone(),
            self.get_req(&format!("{}/Files", self.base)),
        )
        .collect_all()
        .await
    }

    /// Lists every file and folder below this folder, at any depth.
    ///
    /// Folders named `Forms` (the system folder of a library) are left out unless
    /// `include_system` is set. Query options apply to every listing request.
    pub async fn list_recursive(&self, include_system: bool) -> Result<Vec<FolderEntry>> {
        let mut out = Vec::new();
        let mut queue = VecDeque::from([self.clone()]);
        while let Some(folder) = queue.pop_front() {
            for f in folder.folders().await? {
                if !include_system && f.name.eq_ignore_ascii_case("Forms") {
                    continue;
                }
                let mut sub = FolderRequest::new(self.inner.clone(), &f.server_relative_url);
                sub.query = self.query.clone();
                queue.push_back(sub);
                out.push(FolderEntry::Folder(f));
            }
            out.extend(
                folder
                    .files()
                    .await?
                    .into_iter()
                    .map(|f| FolderEntry::File(Box::new(f))),
            );
        }
        Ok(out)
    }

    /// Creates this folder (and returns its properties).
    pub async fn create(&self) -> Result<FolderInfo> {
        let mut req = RawRequest::new(Method::POST, "/web/folders");
        req.body = Body::Json(json!({ "ServerRelativeUrl": self.url }));
        self.inner.write(req).await?.json()
    }

    /// Deletes the folder and everything in it.
    pub async fn delete(&self) -> Result<()> {
        self.inner
            .tunnel("DELETE", self.base.clone(), Body::None)
            .await?;
        Ok(())
    }

    /// Moves the folder to the recycle bin and returns the recycle bin item id.
    pub async fn recycle(&self) -> Result<String> {
        let req = RawRequest::new(Method::POST, format!("{}/Recycle", self.base));
        let doc: Value = self.inner.write(req).await?.json()?;
        action_string(&doc, "Recycle")
            .ok_or_else(|| Error::Config("the recycle call returned no recycle bin item id".into()))
    }

    /// Moves the folder to `new_url` (server-relative), which must not exist.
    pub async fn move_to(&self, new_url: &str) -> Result<()> {
        let req = RawRequest::new(
            Method::POST,
            format!("{}/MoveTo(newurl='{}')", self.base, escape_path(new_url)),
        );
        self.inner.write(req).await?;
        Ok(())
    }

    /// Renames the folder within its parent.
    pub async fn rename(&self, new_name: &str) -> Result<()> {
        self.move_to(&format!("{}/{}", parent_of(&self.url), new_name))
            .await
    }

    /// Copies the folder to `new_url` (server-relative) with `SP.MoveCopyUtil`, because folders
    /// have no direct copy endpoint.
    pub async fn copy_to(&self, new_url: &str) -> Result<()> {
        let base = Url::parse(self.inner.t.base_url())
            .map_err(|e| Error::Config(format!("invalid site URL: {e}")))?;
        let origin = base.origin().ascii_serialization();
        let path = |p: &str| {
            json!({
                "__metadata": { "type": "SP.ResourcePath" },
                "DecodedUrl": format!("{origin}{p}"),
            })
        };
        let mut req = RawRequest::new(Method::POST, "/SP.MoveCopyUtil.CopyFolderByPath");
        req.headers.append(
            CONTENT_TYPE,
            HeaderValue::from_static("application/json;odata=verbose"),
        );
        req.body = Body::Json(json!({
            "srcPath": path(&self.url),
            "destPath": path(new_url),
            "options": {
                "__metadata": { "type": "SP.MoveCopyOptions" },
                "KeepBoth": false,
                "ShouldBypassSharedLocks": true,
            },
        }));
        self.inner.write(req).await?;
        Ok(())
    }

    /// Uploads a file into this folder, optionally overwriting an existing one.
    pub async fn upload(
        &self,
        name: &str,
        content: impl Into<Bytes>,
        overwrite: bool,
    ) -> Result<FileInfo> {
        let mut req = RawRequest::new(
            Method::POST,
            format!(
                "{}/Files/add(url='{}',overwrite={})",
                self.base,
                escape_path(name),
                overwrite
            ),
        );
        req.body = Body::Bytes(content.into());
        self.inner.write(req).await?.json()
    }
}
query_methods!(FolderRequest);

/// A file identified by server-relative URL.
#[derive(Debug, Clone)]
#[must_use = "builders do nothing until a request is sent"]
pub struct FileRequest {
    inner: Arc<Inner>,
    url: String,
    base: String,
    query: QueryOptions,
}

impl FileRequest {
    pub(crate) fn new(inner: Arc<Inner>, server_relative_url: &str) -> Self {
        let base = format!(
            "/web/GetFileByServerRelativePath(decodedurl='{}')",
            escape_path(server_relative_url)
        );
        Self {
            inner,
            url: server_relative_url.to_owned(),
            base,
            query: QueryOptions::new(),
        }
    }

    async fn action(&self, path: String) -> Result<()> {
        self.inner
            .write(RawRequest::new(Method::POST, path))
            .await?;
        Ok(())
    }

    /// Fetches file properties. Use `.expand("ListItemAllFields")`, `.expand("Author")` and
    /// similar to include related data.
    pub async fn get(&self) -> Result<FileInfo> {
        let mut r = RawRequest::new(Method::GET, self.base.as_str());
        r.query = self.query.pairs().to_vec();
        self.inner.t.send(&r).await?.json()
    }

    /// Downloads the file content.
    pub async fn download(&self) -> Result<Bytes> {
        Ok(self
            .inner
            .t
            .send(&RawRequest::new(
                Method::GET,
                format!("{}/$value", self.base),
            ))
            .await?
            .body)
    }

    /// Downloads the file content into `writer` as it arrives, returning the bytes written.
    ///
    /// Nothing is written when the service answers with an error status.
    pub async fn download_to<W: AsyncWrite + Unpin>(&self, writer: &mut W) -> Result<u64> {
        self.inner
            .t
            .send_stream(&RawRequest::new(
                Method::GET,
                format!("{}/$value", self.base),
            ))
            .await?
            .copy_to(writer)
            .await
    }

    /// Deletes the file.
    pub async fn delete(&self) -> Result<()> {
        self.inner
            .tunnel("DELETE", self.base.clone(), Body::None)
            .await?;
        Ok(())
    }

    /// Copies the file to `new_url` (server-relative). An existing file is replaced only when
    /// `overwrite` is set; otherwise the service answers with an error.
    pub async fn copy_to(&self, new_url: &str, overwrite: bool) -> Result<()> {
        self.action(format!(
            "{}/copyTo(strnewurl='{}',boverwrite={})",
            self.base,
            escape_path(new_url),
            overwrite
        ))
        .await
    }

    /// Moves the file to `new_url` (server-relative), replacing an existing file only when
    /// `overwrite` is set.
    pub async fn move_to(&self, new_url: &str, overwrite: bool) -> Result<()> {
        self.action(format!(
            "{}/moveTo(newurl='{}',flags={})",
            self.base,
            escape_path(new_url),
            u8::from(overwrite)
        ))
        .await
    }

    /// Renames the file within its folder, keeping its other properties and versions.
    pub async fn rename(&self, new_name: &str) -> Result<()> {
        self.move_to(&format!("{}/{}", parent_of(&self.url), new_name), false)
            .await
    }

    /// Checks the file out.
    pub async fn checkout(&self) -> Result<()> {
        self.action(format!("{}/checkout", self.base)).await
    }

    /// Checks the file in with a comment.
    pub async fn checkin(&self, comment: &str, kind: CheckInKind) -> Result<()> {
        self.action(format!(
            "{}/checkin(comment='{}',checkintype={})",
            self.base,
            escape_path(comment),
            kind.code()
        ))
        .await
    }

    /// Discards a checkout.
    pub async fn undo_checkout(&self) -> Result<()> {
        self.action(format!("{}/undocheckout", self.base)).await
    }

    /// Publishes the file with a comment.
    pub async fn publish(&self, comment: &str) -> Result<()> {
        self.action(format!(
            "{}/publish(comment='{}')",
            self.base,
            escape_path(comment)
        ))
        .await
    }

    /// Unpublishes the file with a comment.
    pub async fn unpublish(&self, comment: &str) -> Result<()> {
        self.action(format!(
            "{}/unpublish(comment='{}')",
            self.base,
            escape_path(comment)
        ))
        .await
    }

    /// Approves a file waiting for content approval.
    pub async fn approve(&self, comment: &str) -> Result<()> {
        self.action(format!(
            "{}/approve(comment='{}')",
            self.base,
            escape_path(comment)
        ))
        .await
    }

    /// Denies a file waiting for content approval.
    pub async fn deny(&self, comment: &str) -> Result<()> {
        self.action(format!(
            "{}/deny(comment='{}')",
            self.base,
            escape_path(comment)
        ))
        .await
    }

    /// Lists the versions of the file across all pages.
    pub async fn versions(&self) -> Result<Vec<FileVersion>> {
        Pager::new(
            self.inner.t.clone(),
            RawRequest::new(Method::GET, format!("{}/Versions", self.base)),
        )
        .collect_all()
        .await
    }

    /// Reads one version by its id.
    pub async fn version(&self, id: i64) -> Result<FileVersion> {
        self.inner
            .t
            .send(&RawRequest::new(
                Method::GET,
                format!("{}/Versions({id})", self.base),
            ))
            .await?
            .json()
    }

    /// Downloads the content of the version with this id.
    pub async fn download_version(&self, id: i64) -> Result<Bytes> {
        Ok(self
            .inner
            .t
            .send(&RawRequest::new(
                Method::GET,
                format!("{}/Versions({id})/$value", self.base),
            ))
            .await?
            .body)
    }

    /// Restores the version with this label, for example `"2.0"`.
    pub async fn restore_version(&self, label: &str) -> Result<()> {
        self.action(format!(
            "{}/Versions/restoreByLabel(versionlabel='{}')",
            self.base,
            escape_path(label)
        ))
        .await
    }

    /// Deletes the version with this label.
    pub async fn delete_version(&self, label: &str) -> Result<()> {
        self.action(format!(
            "{}/Versions/deleteByLabel(versionlabel='{}')",
            self.base,
            escape_path(label)
        ))
        .await
    }
}
query_methods!(FileRequest);

#[cfg(test)]
mod tests;
