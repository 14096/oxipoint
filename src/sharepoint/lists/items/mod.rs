mod attachments;
mod comments;

pub use attachments::{AttachmentRequest, AttachmentsRequest};
pub use comments::CommentsRequest;

use std::sync::Arc;

use reqwest::Method;
use serde::Serialize;

use serde_json::{Map, Value, json};

use crate::http::header_value;
use crate::{
    Error, Result,
    fields::Fields,
    http::{Body, Pager, QueryOptions, RawRequest, query::query_methods},
    sharepoint::{
        ContentType, FieldResult, FileInfo, FolderInfo, Inner, ItemVersion, ListInfo, ListItem,
        PermissionsRequest, SpUser, ValidateOptions,
        inner::{REQUEST_DIGEST, get_req, json_body, post, post_action},
    },
};

fn validate_body(fields: &Fields, opts: &ValidateOptions) -> Result<Map<String, Value>> {
    let form: Vec<Value> = fields
        .form_values()?
        .into_iter()
        .map(|(n, v)| json!({ "FieldName": n, "FieldValue": v }))
        .collect();
    let mut body = Map::new();
    body.insert("formValues".into(), Value::Array(form));
    body.insert("bNewDocumentUpdate".into(), opts.new_document_update.into());
    body.insert(
        "checkInComment".into(),
        opts.check_in_comment
            .clone()
            .map_or(Value::Null, Value::String),
    );
    Ok(body)
}

fn field_results(doc: Value) -> Result<Vec<FieldResult>> {
    let items = doc
        .get("value")
        .or_else(|| doc.pointer("/d/results"))
        .cloned()
        .ok_or_else(|| Error::Config("validated write returned no results".into()))?;
    Ok(serde_json::from_value(items)?)
}

/// A list's items collection.
#[derive(Debug, Clone)]
#[must_use = "builders do nothing until a request is sent"]
pub struct ItemsRequest {
    inner: Arc<Inner>,
    base: String,
    list_base: String,
    query: QueryOptions,
}

impl ItemsRequest {
    pub(crate) fn new(inner: Arc<Inner>, base: String, list_base: String) -> Self {
        Self {
            inner,
            base,
            list_base,
            query: QueryOptions::new(),
        }
    }

    /// Lists items, following paging links.
    pub async fn list(&self) -> Result<Vec<ListItem>> {
        self.pages().collect_all().await
    }

    /// Returns a pager.
    pub fn pages(&self) -> Pager<ListItem> {
        Pager::new(self.inner.t.clone(), get_req(&self.base, &self.query))
    }

    /// Creates an item from column values.
    pub async fn create<F: Serialize>(&self, fields: &F) -> Result<ListItem> {
        let mut req = RawRequest::new(Method::POST, self.base.as_str());
        req.body = Body::Json(serde_json::to_value(fields)?);
        self.inner.write(req).await?.json()
    }

    /// Creates an item with form validation, optionally inside a folder.
    ///
    /// `folder_path` is the server-relative URL of the folder, such as
    /// `/sites/t/Lists/Tasks/Open`. Columns are sent as formatted text, so only kinds with a
    /// text form are accepted (not people, multi-lookups or multi-term metadata). The result
    /// has one entry per column; a rejected column is not an error of the call.
    pub async fn validate_create(
        &self,
        fields: &Fields,
        folder_path: Option<&str>,
        opts: &ValidateOptions,
    ) -> Result<Vec<FieldResult>> {
        let mut body = validate_body(fields, opts)?;
        let mut info = json!({ "UnderlyingObjectType": 0 });
        if let (Some(p), Some(o)) = (folder_path, info.as_object_mut()) {
            o.insert(
                "FolderPath".into(),
                json!({"__metadata": {"type": "SP.ResourcePath"}, "DecodedUrl": p}),
            );
        }
        body.insert("listItemCreateInfo".into(), info);
        let doc: Value = post(
            &self.inner,
            format!("{}/AddValidateUpdateItemUsingPath", self.list_base),
            Body::Json(Value::Object(body)),
        )
        .await?;
        field_results(doc)
    }

    /// Queries items with a CAML `<View>` document (`GetItems`), following paging links.
    pub async fn caml(&self, view_xml: &str) -> Result<Pager<ListItem>> {
        let digest = self.inner.digest().await?;
        let mut req = RawRequest::new(Method::POST, format!("{}/getitems", self.list_base));
        req.headers.append(REQUEST_DIGEST, header_value(&digest)?);
        req.body = Body::Json(json!({
            "query": {"__metadata": {"type": "SP.CamlQuery"}, "ViewXml": view_xml}
        }));
        Ok(Pager::new(self.inner.t.clone(), req))
    }

    /// Counts the items (honours `filter`).
    pub async fn count(&self) -> Result<u64> {
        let resp = self
            .inner
            .t
            .send(&get_req(&format!("{}/$count", self.base), &self.query))
            .await?;
        let text = resp.text();
        let text = text.trim();
        if let Ok(n) = text.parse() {
            return Ok(n);
        }
        let v: serde_json::Value = serde_json::from_str(text)?;
        let n = v.get("value").unwrap_or(&v);
        n.as_u64()
            .or_else(|| n.as_str().and_then(|s| s.parse().ok()))
            .ok_or_else(|| crate::Error::Config(format!("unexpected count response: {text}")))
    }
}
query_methods!(ItemsRequest);

/// One list item.
#[derive(Debug, Clone)]
#[must_use = "builders do nothing until a request is sent"]
pub struct ItemRequest {
    inner: Arc<Inner>,
    base: String,
    query: QueryOptions,
}

impl ItemRequest {
    pub(crate) fn new(inner: Arc<Inner>, base: String) -> Self {
        Self {
            inner,
            base,
            query: QueryOptions::new(),
        }
    }

    /// Fetches the item.
    pub async fn get(&self) -> Result<ListItem> {
        self.inner
            .t
            .send(&get_req(&self.base, &self.query))
            .await?
            .json()
    }

    /// Updates the given columns (MERGE).
    pub async fn update<F: Serialize>(&self, fields: &F) -> Result<()> {
        self.inner
            .tunnel("MERGE", self.base.clone(), json_body(fields)?)
            .await?;
        Ok(())
    }

    /// Updates the given columns only if the item still has `etag` (sent as `IF-MATCH`).
    pub async fn update_with_etag<F: Serialize>(&self, fields: &F, etag: &str) -> Result<()> {
        self.inner
            .tunnel_match("MERGE", self.base.clone(), json_body(fields)?, etag)
            .await?;
        Ok(())
    }

    /// Updates columns with form validation and reports a result per column.
    ///
    /// Columns are sent as formatted text, so only kinds with a text form are accepted.
    pub async fn validate_update(
        &self,
        fields: &Fields,
        opts: &ValidateOptions,
    ) -> Result<Vec<FieldResult>> {
        let body = validate_body(fields, opts)?;
        let doc: Value = post(
            &self.inner,
            format!("{}/ValidateUpdateListItem", self.base),
            Body::Json(Value::Object(body)),
        )
        .await?;
        field_results(doc)
    }

    async fn read<T: serde::de::DeserializeOwned>(&self, suffix: &str) -> Result<T> {
        self.inner
            .t
            .send(&get_req(&format!("{}/{suffix}", self.base), &self.query))
            .await?
            .json()
    }

    /// The values as the text shown in views.
    pub async fn field_values_as_text(&self) -> Result<Map<String, Value>> {
        self.read("FieldValuesAsText").await
    }

    /// The values as HTML.
    pub async fn field_values_as_html(&self) -> Result<Map<String, Value>> {
        self.read("FieldValuesAsHtml").await
    }

    /// The values as shown in the edit form.
    pub async fn field_values_for_edit(&self) -> Result<Map<String, Value>> {
        self.read("FieldValuesForEdit").await
    }

    /// The item's content type.
    pub async fn content_type(&self) -> Result<ContentType> {
        self.read("ContentType").await
    }

    /// The list the item belongs to.
    pub async fn parent_list(&self) -> Result<ListInfo> {
        self.read("ParentList").await
    }

    /// The file of a document item.
    pub async fn file(&self) -> Result<FileInfo> {
        self.read("File").await
    }

    /// The folder of a folder item.
    pub async fn folder(&self) -> Result<FolderInfo> {
        self.read("Folder").await
    }

    /// Likes the item as the signed-in user.
    pub async fn like(&self) -> Result<()> {
        post_action(&self.inner, format!("{}/like", self.base), Body::None).await
    }

    /// Removes the signed-in user's like.
    pub async fn unlike(&self) -> Result<()> {
        post_action(&self.inner, format!("{}/unlike", self.base), Body::None).await
    }

    /// The users who liked the item.
    pub async fn liked_by(&self) -> Result<Vec<SpUser>> {
        let mut req = get_req(&format!("{}/likedByInformation", self.base), &self.query);
        req.query.push(("$expand".into(), "likedBy".into()));
        let doc: Value = self.inner.t.send(&req).await?.json()?;
        let users = doc
            .get("likedBy")
            .or_else(|| doc.get("LikedBy"))
            .cloned()
            .unwrap_or(Value::Array(vec![]));
        Ok(serde_json::from_value(users)?)
    }

    /// The item's comments.
    pub fn comments(&self) -> CommentsRequest {
        CommentsRequest::new(self.inner.clone(), format!("{}/Comments", self.base))
    }

    /// Restores the version with the given label (such as `2.0`).
    pub async fn restore_version(&self, label: &str) -> Result<()> {
        post_action(
            &self.inner,
            format!("{}/Versions/restoreByLabel", self.base),
            Body::Json(json!({ "versionLabel": label })),
        )
        .await
    }

    /// Deletes the item permanently.
    pub async fn delete(&self) -> Result<()> {
        self.inner
            .tunnel("DELETE", self.base.clone(), Body::None)
            .await?;
        Ok(())
    }

    /// Moves the item to the recycle bin.
    pub async fn recycle(&self) -> Result<()> {
        post_action(&self.inner, format!("{}/recycle", self.base), Body::None).await
    }

    /// The versions of the item.
    pub async fn versions(&self) -> Result<Vec<ItemVersion>> {
        Pager::new(
            self.inner.t.clone(),
            get_req(&format!("{}/versions", self.base), &self.query),
        )
        .collect_all()
        .await
    }

    /// The item's attachments.
    pub fn attachments(&self) -> AttachmentsRequest {
        AttachmentsRequest::new(self.inner.clone(), format!("{}/AttachmentFiles", self.base))
    }

    /// Role assignments and inheritance of the item.
    pub fn permissions(&self) -> PermissionsRequest {
        PermissionsRequest::new(self.inner.clone(), self.base.clone())
    }
}
query_methods!(ItemRequest);

#[cfg(test)]
mod tests;
