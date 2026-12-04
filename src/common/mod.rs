//! Types shared by the Graph and SharePoint clients: errors, secrets, typed column values and
//! OData filters. Everything here is re-exported at the crate root, so paths such as
//! `oxipoint::Error` and `oxipoint::fields::Fields` are unchanged.

mod error;
pub mod fields;
pub mod filter;
mod secret;

pub use error::{Error, Result};
pub use secret::Secret;
