use std::{str::FromStr, sync::Arc};

use bytes::Bytes;
use reqwest::{Method, StatusCode, header::CONTENT_TYPE};
use serde::{Serialize, de::Error as _};

use super::{
    Inner,
    inner::{ACCEPT, REQUEST_DIGEST},
};
use crate::http::header_value;
use crate::{
    Error, Result,
    http::{BatchResult, Body, RawRequest, header_map},
};

const CRLF: &str = "\r\n";

/// One sub-request of a [`SharePointBatch`].
#[derive(Debug, Clone)]
#[must_use = "builders do nothing until a request is sent"]
pub struct SharePointBatchRequest {
    method: Method,
    path: String,
    headers: Vec<(String, String)>,
    body: Option<String>,
}

impl SharePointBatchRequest {
    /// A sub-request for `path`, relative to `<site>/_api` (for example `/web/title`).
    pub fn new(method: Method, path: impl Into<String>) -> Self {
        Self {
            method,
            path: path.into(),
            headers: Vec::new(),
            body: None,
        }
    }

    /// Adds a header.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Sets a JSON body.
    pub fn json<T: Serialize>(mut self, body: &T) -> Result<Self> {
        self.body = Some(serde_json::to_string(body)?);
        Ok(self)
    }

    fn is_write(&self) -> bool {
        self.method != Method::GET
    }
}

#[derive(Debug)]
enum Group {
    Single(usize),
    Changeset(Vec<usize>),
}

/// Several SharePoint calls sent in one `multipart/mixed` request. Get one from
/// `SharePointClient::batch`.
#[derive(Debug)]
#[must_use = "builders do nothing until a request is sent"]
pub struct SharePointBatch {
    inner: Arc<Inner>,
    requests: Vec<SharePointBatchRequest>,
    groups: Vec<Group>,
}

impl SharePointBatch {
    pub(crate) fn new(inner: Arc<Inner>) -> Self {
        Self {
            inner,
            requests: Vec::new(),
            groups: Vec::new(),
        }
    }

    /// Number of sub-requests added so far.
    pub fn len(&self) -> usize {
        self.requests.len()
    }

    /// Whether no sub-request was added.
    pub fn is_empty(&self) -> bool {
        self.requests.is_empty()
    }

    fn check(request: &SharePointBatchRequest) -> Result<()> {
        if request.path.starts_with("http://") || request.path.starts_with("https://") {
            return Err(Error::Config(
                "batch request paths must be relative to the site's _api".into(),
            ));
        }
        Ok(())
    }

    /// Adds a sub-request and returns its position in the result list.
    pub fn add(&mut self, request: SharePointBatchRequest) -> Result<usize> {
        Self::check(&request)?;
        let idx = self.requests.len();
        self.requests.push(request);
        self.groups.push(Group::Single(idx));
        Ok(idx)
    }

    /// Adds write sub-requests that the service applies all or nothing, and returns their
    /// positions in the result list. When one fails, every request of the changeset reports that
    /// failure. Reads cannot be part of a changeset.
    pub fn add_changeset(
        &mut self,
        requests: impl IntoIterator<Item = SharePointBatchRequest>,
    ) -> Result<Vec<usize>> {
        let requests: Vec<_> = requests.into_iter().collect();
        for r in &requests {
            Self::check(r)?;
            if !r.is_write() {
                return Err(Error::Config(
                    "only writes can be part of a changeset".into(),
                ));
            }
        }
        let start = self.requests.len();
        let idxs: Vec<usize> = (start..start + requests.len()).collect();
        self.requests.extend(requests);
        if !idxs.is_empty() {
            self.groups.push(Group::Changeset(idxs.clone()));
        }
        Ok(idxs)
    }

    fn write_part(&self, out: &mut String, r: &SharePointBatchRequest, digest: Option<&str>) {
        out.push_str("Content-Type: application/http");
        out.push_str(CRLF);
        out.push_str("Content-Transfer-Encoding: binary");
        out.push_str(CRLF);
        out.push_str(CRLF);
        let path = if r.path.starts_with('/') {
            r.path.clone()
        } else {
            format!("/{}", r.path)
        };
        out.push_str(&format!(
            "{} {}{} HTTP/1.1{CRLF}",
            r.method.as_str(),
            self.inner.t.base_url(),
            path
        ));
        let has = |name: &str| r.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name));
        if !has("accept") {
            out.push_str(&format!("Accept: {ACCEPT}{CRLF}"));
        }
        if r.body.is_some() && !has("content-type") {
            out.push_str(&format!("Content-Type: {ACCEPT}{CRLF}"));
        }
        if let Some(d) = digest
            && r.is_write()
            && !has("x-requestdigest")
        {
            out.push_str(&format!("X-RequestDigest: {d}{CRLF}"));
        }
        for (k, v) in &r.headers {
            out.push_str(&format!("{k}: {v}{CRLF}"));
        }
        out.push_str(CRLF);
        if let Some(b) = &r.body {
            out.push_str(b);
            out.push_str(CRLF);
        }
    }

    fn build_body(&self, batch_id: &str, digest: Option<&str>) -> String {
        let mut out = String::new();
        let mut cs_no = 0;
        for g in &self.groups {
            out.push_str(&format!("--batch_{batch_id}{CRLF}"));
            match g {
                Group::Single(i) => self.write_part(&mut out, &self.requests[*i], digest),
                Group::Changeset(idxs) => {
                    cs_no += 1;
                    let cs = format!("changeset_{batch_id}_{cs_no}");
                    out.push_str(&format!(
                        "Content-Type: multipart/mixed; boundary=\"{cs}\"{CRLF}{CRLF}"
                    ));
                    for i in idxs {
                        out.push_str(&format!("--{cs}{CRLF}"));
                        self.write_part(&mut out, &self.requests[*i], digest);
                    }
                    out.push_str(&format!("--{cs}--{CRLF}"));
                }
            }
        }
        out.push_str(&format!("--batch_{batch_id}--{CRLF}"));
        out
    }

    /// Sends the batch and returns one result per sub-request, in the order they were added.
    ///
    /// A failing sub-request does not fail this call; read its [`BatchResult`]. Writes carry the
    /// form digest.
    pub async fn send(self) -> Result<Vec<BatchResult>> {
        if self.requests.is_empty() {
            return Ok(Vec::new());
        }
        let has_write = self.requests.iter().any(SharePointBatchRequest::is_write);
        let digest = if has_write {
            Some(self.inner.digest().await?)
        } else {
            None
        };
        let batch_id = format!("{:032x}", rand::random::<u128>());
        let mut req = RawRequest::new(Method::POST, "/$batch");
        req.headers.append(
            CONTENT_TYPE,
            header_value(&format!("multipart/mixed; boundary=batch_{batch_id}"))?,
        );
        if let Some(d) = &digest {
            req.headers.append(REQUEST_DIGEST, header_value(d)?);
        }
        req.body = Body::Bytes(Bytes::from(self.build_body(&batch_id, digest.as_deref())));
        let resp = self.inner.t.send(&req).await?;
        let content_type = resp
            .headers
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let boundary = boundary_of(&content_type).ok_or_else(|| {
            serde_json::Error::custom("the batch response is not multipart (no boundary)")
        })?;
        let parts = parse_multipart(&resp.text(), &boundary)?;
        self.assign(parts)
    }

    fn assign(&self, parts: Vec<Part>) -> Result<Vec<BatchResult>> {
        if parts.len() != self.groups.len() {
            return Err(serde_json::Error::custom(format!(
                "the batch response has {} parts, expected {}",
                parts.len(),
                self.groups.len()
            ))
            .into());
        }
        let mut out: Vec<Option<BatchResult>> = vec![None; self.requests.len()];
        for (group, part) in self.groups.iter().zip(parts) {
            match (group, part) {
                (Group::Single(i), Part::Single(r)) => out[*i] = Some(r),
                (Group::Single(i), Part::Group(mut rs)) if !rs.is_empty() => {
                    out[*i] = Some(rs.swap_remove(0));
                }
                (Group::Changeset(idxs), part) => {
                    let results = match part {
                        Part::Single(r) => vec![r],
                        Part::Group(rs) => rs,
                    };
                    if let Some(failed) = results.iter().find(|r| !r.is_success()) {
                        for i in idxs {
                            out[*i] = Some(failed.clone());
                        }
                    } else if results.len() == idxs.len() {
                        for (i, r) in idxs.iter().zip(results) {
                            out[*i] = Some(r);
                        }
                    } else {
                        return Err(serde_json::Error::custom(format!(
                            "a changeset of {} requests got {} results",
                            idxs.len(),
                            results.len()
                        ))
                        .into());
                    }
                }
                _ => {
                    return Err(
                        serde_json::Error::custom("an empty part in the batch response").into(),
                    );
                }
            }
        }
        out.into_iter()
            .map(|r| {
                r.ok_or_else(|| {
                    serde_json::Error::custom("the batch response is missing a result").into()
                })
            })
            .collect()
    }
}

#[derive(Debug)]
enum Part {
    Single(BatchResult),
    Group(Vec<BatchResult>),
}

fn boundary_of(content_type: &str) -> Option<String> {
    let (_, rest) = content_type.split_once("boundary=")?;
    let b = rest.split(';').next()?.trim().trim_matches('"');
    (!b.is_empty()).then(|| b.to_owned())
}

/// Splits a `multipart/mixed` body into its parts. Nested multipart parts (changesets) become a
/// [`Part::Group`].
fn parse_multipart(text: &str, boundary: &str) -> Result<Vec<Part>> {
    let text = text.replace("\r\n", "\n");
    let delimiter = format!("--{boundary}");
    let mut parts = Vec::new();
    for segment in text.split(&delimiter).skip(1) {
        if segment.starts_with("--") {
            break;
        }
        let segment = segment.strip_prefix('\n').unwrap_or(segment);
        let (head, content) = segment
            .split_once("\n\n")
            .ok_or_else(|| serde_json::Error::custom("a batch part has no headers"))?;
        let nested = head
            .lines()
            .find(|l| {
                l.to_ascii_lowercase().starts_with("content-type:") && l.contains("multipart/")
            })
            .and_then(boundary_of);
        if let Some(inner) = nested {
            // `content` starts after the blank line; re-add the delimiter lookup context.
            let mut results = Vec::new();
            for p in parse_multipart(content, &inner)? {
                match p {
                    Part::Single(r) => results.push(r),
                    Part::Group(rs) => results.extend(rs),
                }
            }
            parts.push(Part::Group(results));
        } else {
            parts.push(Part::Single(parse_http_response(content)?));
        }
    }
    Ok(parts)
}

fn parse_http_response(content: &str) -> Result<BatchResult> {
    let (head, body) = content
        .split_once("\n\n")
        .unwrap_or((content.trim_end_matches('\n'), ""));
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| StatusCode::from_str(s).ok())
        .ok_or_else(|| serde_json::Error::custom("a batch part has no HTTP status line"))?;
    let headers = header_map(lines.filter_map(|l| l.split_once(':')));
    let body = body.trim_end_matches('\n');
    Ok(BatchResult::new(
        status,
        headers,
        Bytes::from(body.to_owned()),
    ))
}

#[cfg(test)]
mod tests;
