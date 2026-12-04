//! Shared HTTP plumbing: transport with auth and retry, generic requests, paging.

mod batch;
pub(crate) mod odata;
mod pager;
pub(crate) mod query;
mod request;
#[cfg(feature = "sharepoint")]
pub(crate) mod serde_helpers;
mod transport;

pub use batch::BatchResult;
#[cfg(any(feature = "graph", feature = "sharepoint"))]
pub(crate) use batch::header_map;
pub use pager::Pager;
pub use query::QueryOptions;
#[cfg(any(feature = "graph", feature = "sharepoint"))]
pub(crate) use request::header_value;
pub use request::{Body, RawRequest, RequestBuilder, Response, StreamBody};
pub use transport::{StreamResponse, Transport, TransportConfig};

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

const PATH_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~')
    .remove(b'/');

/// Percent-encodes a path, keeping `/` separators.
pub fn encode_path(path: &str) -> String {
    utf8_percent_encode(path, PATH_SET).to_string()
}
