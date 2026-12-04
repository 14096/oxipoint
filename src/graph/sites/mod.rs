mod columns;
mod content_types;
mod models;
mod pages;
mod permissions;

pub use columns::{ColumnRequest, ColumnsRequest};
pub use content_types::{ContentTypeRequest, ContentTypesRequest};
pub use models::{
    CanvasLayout, Column, ContentType, HorizontalSection, HorizontalSectionColumn, NewSitePage,
    Permission, PublishingState, Site, SiteCollection, SitePage, WebPart,
};
pub use pages::{PageRequest, PagesRequest, WebPartRequest, WebPartsRequest};
pub use permissions::{PermissionRequest, PermissionsRequest};

use std::sync::Arc;

use crate::graph::*;
use crate::{
    Result,
    http::{
        Pager, QueryOptions, Transport, encode_path, odata::path_literal, query::query_methods,
    },
};

/// `/sites` — site lookup and search.
#[derive(Debug, Clone)]
#[must_use = "builders do nothing until a request is sent"]
pub struct SitesRequest {
    t: Arc<Transport>,
}

impl SitesRequest {
    pub(crate) fn new(t: Arc<Transport>) -> Self {
        Self { t }
    }

    /// The tenant root site.
    pub fn root(&self) -> SiteRequest {
        SiteRequest::new(self.t.clone(), "/sites/root".to_owned())
    }

    /// A site by composite id.
    pub fn by_id(&self, id: &str) -> SiteRequest {
        SiteRequest::new(self.t.clone(), format!("/sites/{}", encode_path(id)))
    }

    /// A site by host name and server-relative path, e.g. `("contoso.sharepoint.com", "/sites/team")`.
    pub fn by_path(&self, host: &str, path: &str) -> SiteRequest {
        let p = path.trim_matches('/');
        SiteRequest::new(self.t.clone(), format!("/sites/{host}:/{}", encode_path(p)))
    }

    /// Every site in the tenant across geographies (`/sites/getAllSites`, application
    /// permissions only).
    pub async fn all(&self) -> Result<Vec<Site>> {
        pager(&self.t, "/sites/getAllSites", &QueryOptions::new())
            .collect_all()
            .await
    }

    /// Searches sites by keyword.
    pub async fn search(&self, text: &str) -> Result<Vec<Site>> {
        let q = QueryOptions::new();
        let mut req = super::request_with("/sites", &q);
        req.query.push(("search".into(), text.to_owned()));
        Pager::<Site>::new(self.t.clone(), req).collect_all().await
    }
}

/// One site.
#[derive(Debug, Clone)]
#[must_use = "builders do nothing until a request is sent"]
pub struct SiteRequest {
    t: Arc<Transport>,
    base: String,
    query: QueryOptions,
}

impl SiteRequest {
    pub(crate) fn new(t: Arc<Transport>, base: String) -> Self {
        Self {
            t,
            base,
            query: QueryOptions::new(),
        }
    }

    /// Fetches the site.
    pub async fn get(&self) -> Result<Site> {
        get_json(&self.t, &self.base, &self.query).await
    }

    /// The site's lists.
    pub fn lists(&self) -> ListsRequest {
        ListsRequest::new(self.t.clone(), format!("{}/lists", self.base))
    }

    /// A list by id or display name.
    pub fn list(&self, id_or_name: &str) -> ListRequest {
        ListRequest::new(
            self.t.clone(),
            format!("{}/lists/{}", self.base, encode_path(id_or_name)),
        )
    }

    /// The site's subsites, across all pages.
    pub async fn sites(&self) -> Result<Vec<Site>> {
        pager(
            &self.t,
            &format!("{}/sites", self.base),
            &QueryOptions::new(),
        )
        .collect_all()
        .await
    }

    /// A subsite by id.
    pub fn subsite(&self, id: &str) -> SiteRequest {
        SiteRequest::new(
            self.t.clone(),
            format!("{}/sites/{}", self.base, encode_path(id)),
        )
    }

    /// A subsite by path relative to this site, e.g. `"child"` or `"child/grandchild"`.
    ///
    /// Uses the `getByPath(path='...')` form.
    pub fn site_by_path(&self, path: &str) -> SiteRequest {
        let p = path_literal(path.trim_matches('/'));
        SiteRequest::new(self.t.clone(), format!("{}/getByPath(path={p})", self.base))
    }

    /// The site's columns.
    pub fn columns(&self) -> ColumnsRequest {
        ColumnsRequest::new(self.t.clone(), format!("{}/columns", self.base))
    }

    /// The site's content types.
    pub fn content_types(&self) -> ContentTypesRequest {
        ContentTypesRequest::new(self.t.clone(), format!("{}/contentTypes", self.base))
    }

    /// The site's modern pages.
    pub fn pages(&self) -> PagesRequest {
        PagesRequest::new(self.t.clone(), format!("{}/pages", self.base))
    }

    /// The site's permissions.
    pub fn permissions(&self) -> PermissionsRequest {
        PermissionsRequest::new(self.t.clone(), format!("{}/permissions", self.base))
    }

    /// All-time activity statistics of the site.
    pub async fn analytics(&self) -> Result<Analytics> {
        get_json(
            &self.t,
            &format!("{}/analytics/allTime", self.base),
            &QueryOptions::new(),
        )
        .await
    }

    /// The default document library.
    pub fn drive(&self) -> DriveRequest {
        DriveRequest::new(self.t.clone(), format!("{}/drive", self.base))
    }

    /// All document libraries of the site.
    pub async fn drives(&self) -> Result<Vec<Drive>> {
        pager(
            &self.t,
            &format!("{}/drives", self.base),
            &QueryOptions::new(),
        )
        .collect_all()
        .await
    }
}
query_methods!(SiteRequest);

#[cfg(test)]
mod part_tests;
#[cfg(test)]
mod tests;
