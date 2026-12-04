//! `deserialize_with` helpers for services that are loose about JSON types.

use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// Accepts a string or a number and returns it as a string; anything else is `None`.
pub(crate) fn flex_opt<'de, D: Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<String>, D::Error> {
    Ok(match Option::<Value>::deserialize(d)? {
        Some(Value::String(s)) => Some(s),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    })
}

/// Like [`flex_opt`], with an empty string for a missing value.
pub(crate) fn flex_string<'de, D: Deserializer<'de>>(
    d: D,
) -> std::result::Result<String, D::Error> {
    Ok(flex_opt(d)?.unwrap_or_default())
}

/// Accepts a plain string or the `{ "StringValue": ... }` wrapper used for content type ids.
pub(crate) fn content_type_id<'de, D: Deserializer<'de>>(
    d: D,
) -> std::result::Result<String, D::Error> {
    Ok(match Option::<Value>::deserialize(d)? {
        Some(Value::String(s)) => s,
        Some(Value::Object(o)) => o
            .get("StringValue")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    })
}
