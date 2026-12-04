//! Shared state and request helpers for all SharePoint handles.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use reqwest::{
    Method,
    header::{HeaderName, IF_MATCH},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::sync::Mutex;

use crate::{
    Result,
    http::{Body, QueryOptions, RawRequest, Response, Transport, header_value},
};

pub(crate) const ACCEPT: &str = "application/json;odata=nometadata";
pub(crate) const REQUEST_DIGEST: HeaderName = HeaderName::from_static("x-requestdigest");
pub(crate) const HTTP_METHOD: HeaderName = HeaderName::from_static("x-http-method");

/// State shared by all handles of one client.
#[derive(Debug)]
pub(crate) struct Inner {
    pub(crate) t: Arc<Transport>,
    pub(crate) digest: Mutex<Option<(String, Instant)>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ContextInfo {
    form_digest_value: String,
    form_digest_timeout_seconds: Option<u64>,
}

impl Inner {
    /// Returns a cached or freshly requested form digest.
    pub(crate) async fn digest(&self) -> Result<String> {
        let mut cache = self.digest.lock().await;
        if let Some((v, exp)) = cache.as_ref()
            && Instant::now() < *exp
        {
            return Ok(v.clone());
        }
        let resp = self
            .t
            .send(&RawRequest::new(Method::POST, "/contextinfo"))
            .await?;
        let doc: serde_json::Value = resp.json()?;
        let info: ContextInfo = match doc.pointer("/d/GetContextWebInformation") {
            Some(v) => serde_json::from_value(v.clone())?,
            None => serde_json::from_value(doc)?,
        };
        let ttl = info
            .form_digest_timeout_seconds
            .unwrap_or(1800)
            .saturating_sub(60);
        *cache = Some((
            info.form_digest_value.clone(),
            Instant::now() + Duration::from_secs(ttl),
        ));
        Ok(info.form_digest_value)
    }

    /// Sends a write request carrying the form digest.
    pub(crate) async fn write(&self, mut req: RawRequest) -> Result<Response> {
        let digest = self.digest().await?;
        req.headers.append(REQUEST_DIGEST, header_value(&digest)?);
        self.t.send(&req).await
    }

    /// POST with `X-HTTP-Method` tunnelling (MERGE / DELETE) and `IF-MATCH: *`.
    pub(crate) async fn tunnel(&self, verb: &str, path: String, body: Body) -> Result<Response> {
        self.tunnel_match(verb, path, body, "*").await
    }

    /// Like [`Inner::tunnel`] with an explicit `IF-MATCH` etag.
    pub(crate) async fn tunnel_match(
        &self,
        verb: &str,
        path: String,
        body: Body,
        etag: &str,
    ) -> Result<Response> {
        let mut req = RawRequest::new(Method::POST, path);
        req.headers.append(HTTP_METHOD, header_value(verb)?);
        req.headers.append(IF_MATCH, header_value(etag)?);
        req.body = body;
        self.write(req).await
    }
}

pub(crate) fn get_req(path: &str, q: &QueryOptions) -> RawRequest {
    let mut r = RawRequest::new(Method::GET, path);
    r.query = q.pairs().to_vec();
    r
}

pub(crate) fn json_body<F: Serialize>(f: &F) -> Result<Body> {
    Ok(Body::Json(serde_json::to_value(f)?))
}

/// POSTs with the form digest and deserializes the created entity.
pub(crate) async fn post<T: DeserializeOwned>(
    inner: &Inner,
    path: String,
    body: Body,
) -> Result<T> {
    let mut req = RawRequest::new(Method::POST, path);
    req.body = body;
    inner.write(req).await?.json()
}

/// POSTs with the form digest and discards the result.
pub(crate) async fn post_action(inner: &Inner, path: String, body: Body) -> Result<()> {
    let mut req = RawRequest::new(Method::POST, path);
    req.body = body;
    inner.write(req).await?;
    Ok(())
}
