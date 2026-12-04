mod columns;
mod content_types;
mod items;
mod models;
mod permissions;
mod subscriptions;

pub use columns::{ListColumnRequest, ListColumnsRequest};
pub use content_types::{ListContentTypeRequest, ListContentTypesRequest};
pub use items::{ListItemRequest, ListItemsRequest};
pub use models::{
    DeltaPage, ItemActivity, ItemAnalytics, ItemVersion, List, ListFacet, ListItem,
    NewSubscription, Subscription,
};
pub use permissions::ListPermissionsRequest;
pub use subscriptions::ListSubscriptionsRequest;

use std::sync::Arc;

use reqwest::Method;
use serde::Serialize;

use crate::graph::*;
use crate::{
    Result,
    http::{Body, Pager, QueryOptions, RawRequest, Transport, encode_path, query::query_methods},
};

/// A site's lists.
#[derive(Debug, Clone)]
#[must_use = "builders do nothing until a request is sent"]
pub struct ListsRequest {
    t: Arc<Transport>,
    base: String,
    query: QueryOptions,
}

impl ListsRequest {
    pub(crate) fn new(t: Arc<Transport>, base: String) -> Self {
        Self {
            t,
            base,
            query: QueryOptions::new(),
        }
    }

    /// Lists all lists, following paging links.
    pub async fn list(&self) -> Result<Vec<List>> {
        self.pages().collect_all().await
    }

    /// Returns a pager.
    pub fn pages(&self) -> Pager<List> {
        pager(&self.t, &self.base, &self.query)
    }

    /// Creates a list from a definition (display name and `list.template`) and returns it.
    pub async fn create<F: Serialize>(&self, definition: &F) -> Result<List> {
        let mut req = RawRequest::new(Method::POST, self.base.as_str());
        req.body = Body::Json(serde_json::to_value(definition)?);
        self.t.send(&req).await?.json()
    }
}
query_methods!(ListsRequest);

/// One list.
#[derive(Debug, Clone)]
#[must_use = "builders do nothing until a request is sent"]
pub struct ListRequest {
    t: Arc<Transport>,
    base: String,
    query: QueryOptions,
}

impl ListRequest {
    pub(crate) fn new(t: Arc<Transport>, base: String) -> Self {
        Self {
            t,
            base,
            query: QueryOptions::new(),
        }
    }

    /// Fetches the list.
    pub async fn get(&self) -> Result<List> {
        get_json(&self.t, &self.base, &self.query).await
    }

    /// Updates list properties (PATCH) and returns the updated list.
    pub async fn update<F: Serialize>(&self, changes: &F) -> Result<List> {
        let mut req = RawRequest::new(Method::PATCH, self.base.as_str());
        req.body = Body::Json(serde_json::to_value(changes)?);
        self.t.send(&req).await?.json()
    }

    /// Deletes the list.
    pub async fn delete(&self) -> Result<()> {
        self.t
            .send(&RawRequest::new(Method::DELETE, self.base.as_str()))
            .await?;
        Ok(())
    }

    /// The list's items.
    pub fn items(&self) -> ListItemsRequest {
        ListItemsRequest {
            t: self.t.clone(),
            base: format!("{}/items", self.base),
            query: QueryOptions::new(),
            unindexed: false,
        }
    }

    /// One item by id.
    pub fn item(&self, id: &str) -> ListItemRequest {
        ListItemRequest {
            t: self.t.clone(),
            base: format!("{}/items/{}", self.base, encode_path(id)),
            query: QueryOptions::new(),
        }
    }

    /// The list's columns.
    pub fn columns(&self) -> ListColumnsRequest {
        ListColumnsRequest::new(self.t.clone(), format!("{}/columns", self.base))
    }

    /// The list's permissions.
    pub fn permissions(&self) -> ListPermissionsRequest {
        ListPermissionsRequest::new(self.t.clone(), format!("{}/permissions", self.base))
    }

    /// The list's content types.
    pub fn content_types(&self) -> ListContentTypesRequest {
        ListContentTypesRequest::new(self.t.clone(), format!("{}/contentTypes", self.base))
    }

    /// Change-notification subscriptions on this list.
    ///
    /// Graph subscriptions are global; this handle watches `sites/<site>/lists/<list>`, so
    /// address the site and list by id for it to work.
    pub fn subscriptions(&self) -> ListSubscriptionsRequest {
        ListSubscriptionsRequest {
            t: self.t.clone(),
            resource: self.base.trim_start_matches('/').to_owned(),
        }
    }
}
query_methods!(ListRequest);

#[cfg(test)]
mod tests;
