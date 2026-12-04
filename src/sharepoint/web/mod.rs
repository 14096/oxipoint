//! The SharePoint web (`/web`) and everything addressed beneath it.

use std::sync::Arc;

use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use url::Url;

use super::{
    ContentTypesRequest, FieldsRequest, FolderInfo, Inner, PagesRequest, PermissionsRequest,
    RoleDefinitionsRequest, SiteGroupsRequest, SpUser, UsersRequest,
    inner::{get_req, json_body, post},
};
use crate::{
    Result,
    http::{Body, Pager, QueryOptions, encode_path, query::query_methods},
};

mod features;
mod models;
mod navigation;
mod recycle_bin;

pub use features::FeaturesRequest;
pub use models::{
    Feature, NavigationNode, NewWeb, RecycleBinItem, RegionalSettings, SiteInfo, TimeZone, Web,
};
pub use navigation::{NavigationNodeRequest, NavigationNodesRequest, NavigationRequest};
pub use recycle_bin::{RecycleBinItemRequest, RecycleBinRequest};

/// `/web` — the site itself, or a subweb.
#[derive(Debug, Clone)]
#[must_use = "builders do nothing until a request is sent"]
pub struct WebRequest {
    inner: Arc<Inner>,
    base: String,
    query: QueryOptions,
}

impl WebRequest {
    pub(crate) fn new(inner: Arc<Inner>) -> Self {
        Self::at(inner, "/web".to_owned())
    }

    fn at(inner: Arc<Inner>, base: String) -> Self {
        Self {
            inner,
            base,
            query: QueryOptions::new(),
        }
    }

    async fn get_at<T: DeserializeOwned>(&self, suffix: &str) -> Result<T> {
        let req = get_req(&format!("{}{suffix}", self.base), &self.query);
        self.inner.t.send(&req).await?.json()
    }

    fn pager_at<T: DeserializeOwned>(&self, suffix: &str) -> Pager<T> {
        Pager::new(
            self.inner.t.clone(),
            get_req(&format!("{}{suffix}", self.base), &self.query),
        )
    }

    /// Fetches the web properties.
    pub async fn get(&self) -> Result<Web> {
        self.get_at("").await
    }

    /// Updates the given properties of the web (MERGE).
    pub async fn update<F: Serialize>(&self, properties: &F) -> Result<()> {
        self.inner
            .tunnel("MERGE", self.base.clone(), json_body(properties)?)
            .await?;
        Ok(())
    }

    /// Deletes the web.
    pub async fn delete(&self) -> Result<()> {
        self.inner
            .tunnel("DELETE", self.base.clone(), Body::None)
            .await?;
        Ok(())
    }

    /// Lists child webs.
    pub async fn subwebs(&self) -> Result<Vec<Web>> {
        self.pager_at("/webs").collect_all().await
    }

    /// A subweb by server-relative URL such as `/sites/team/child`.
    ///
    /// The returned handle talks to that web's own `/_api` endpoint, so every
    /// sub-handle (navigation, fields, ...) applies to it.
    pub fn subweb(&self, server_relative_url: &str) -> WebRequest {
        let origin = Url::parse(self.inner.t.base_url())
            .map(|u| u.origin().ascii_serialization())
            .unwrap_or_default();
        let path = encode_path(server_relative_url.trim_matches('/'));
        Self::at(self.inner.clone(), format!("{origin}/{path}/_api/web"))
    }

    /// Creates a subweb.
    pub async fn create_subweb(&self, new: &NewWeb) -> Result<Web> {
        post(
            &self.inner,
            format!("{}/webs/add", self.base),
            Body::Json(json!({ "parameters": new })),
        )
        .await
    }

    /// The parent web.
    pub async fn parent_web(&self) -> Result<Web> {
        self.get_at("/parentweb").await
    }

    /// The site collection this web belongs to.
    pub async fn site_info(&self) -> Result<SiteInfo> {
        let root = self.base.strip_suffix("/web").unwrap_or_default();
        self.inner
            .t
            .send(&get_req(&format!("{root}/site"), &self.query))
            .await?
            .json()
    }

    /// The recycle bin of the site collection this web belongs to.
    pub fn site_recycle_bin(&self) -> RecycleBinRequest {
        let root = self.base.strip_suffix("/web").unwrap_or_default();
        RecycleBinRequest::new(self.inner.clone(), format!("{root}/site/recyclebin"))
    }

    /// The root folder of the web.
    pub async fn root_folder(&self) -> Result<FolderInfo> {
        self.get_at("/rootfolder").await
    }

    /// The list templates of the web.
    pub async fn list_templates(&self) -> Result<Vec<Value>> {
        self.pager_at("/listtemplates").collect_all().await
    }

    /// The web templates available for a locale id.
    pub async fn web_templates(&self, lcid: u32) -> Result<Vec<Value>> {
        self.pager_at(&format!("/getavailablewebtemplates({lcid})"))
            .collect_all()
            .await
    }

    /// The signed-in user.
    pub async fn current_user(&self) -> Result<SpUser> {
        self.get_at("/currentuser").await
    }

    /// Resolves a login name to a user, adding it to the site when missing.
    pub async fn ensure_user(&self, login_name: &str) -> Result<SpUser> {
        post(
            &self.inner,
            format!("{}/ensureuser", self.base),
            Body::Json(json!({ "logonName": login_name })),
        )
        .await
    }

    /// The regional settings (use `expand("TimeZone")` on the web handle to include the time zone).
    pub async fn regional_settings(&self) -> Result<RegionalSettings> {
        self.get_at("/regionalsettings").await
    }

    /// Navigation nodes.
    pub fn navigation(&self) -> NavigationRequest {
        NavigationRequest::new(self.inner.clone(), format!("{}/navigation", self.base))
    }

    /// Site columns of the web.
    pub fn fields(&self) -> FieldsRequest {
        FieldsRequest::new(self.inner.clone(), format!("{}/fields", self.base))
    }

    /// Content types of the web.
    pub fn content_types(&self) -> ContentTypesRequest {
        ContentTypesRequest::new(self.inner.clone(), format!("{}/contenttypes", self.base))
    }

    /// The modern pages of the web.
    pub fn pages(&self) -> PagesRequest {
        PagesRequest::new(self.inner.clone(), "/sitepages/pages".to_owned())
    }

    /// Users of the site collection.
    pub fn users(&self) -> UsersRequest {
        UsersRequest::new(self.inner.clone(), format!("{}/siteusers", self.base))
    }

    /// Site groups.
    pub fn groups(&self) -> SiteGroupsRequest {
        SiteGroupsRequest::new(self.inner.clone(), format!("{}/sitegroups", self.base))
    }

    /// Role definitions.
    pub fn role_definitions(&self) -> RoleDefinitionsRequest {
        RoleDefinitionsRequest::new(self.inner.clone(), format!("{}/roledefinitions", self.base))
    }

    /// Role assignments and inheritance.
    pub fn permissions(&self) -> PermissionsRequest {
        PermissionsRequest::new(self.inner.clone(), self.base.clone())
    }

    /// Activated features.
    pub fn features(&self) -> FeaturesRequest {
        FeaturesRequest::new(self.inner.clone(), format!("{}/features", self.base))
    }

    /// The recycle bin.
    pub fn recycle_bin(&self) -> RecycleBinRequest {
        RecycleBinRequest::new(self.inner.clone(), format!("{}/recyclebin", self.base))
    }
}
query_methods!(WebRequest);

#[cfg(test)]
mod tests;
