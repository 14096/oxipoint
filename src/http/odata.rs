//! Quoting and escaping of values in OData URLs and filters.

#[cfg(any(feature = "graph", feature = "sharepoint"))]
use super::encode_path;

/// Wraps `s` in single quotes, doubling quotes inside it. The result is not percent-encoded
/// (use it for query parameter values, which the transport encodes).
pub(crate) fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Escapes `s` for use inside a quoted OData literal in a URL path: quotes are doubled, then
/// the text is percent-encoded.
#[cfg(any(feature = "graph", feature = "sharepoint"))]
pub(crate) fn escape_path(s: &str) -> String {
    encode_path(&s.replace('\'', "''"))
}

/// A quoted, path-safe OData literal, such as `'it''s%20a'`.
#[cfg(any(feature = "graph", feature = "sharepoint"))]
pub(crate) fn path_literal(s: &str) -> String {
    format!("'{}'", escape_path(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_doubles_single_quotes_without_encoding() {
        assert_eq!(quote("it's a"), "'it''s a'");
    }

    #[cfg(any(feature = "graph", feature = "sharepoint"))]
    #[test]
    fn path_forms_double_quotes_then_percent_encode() {
        assert_eq!(escape_path("it's a/b"), "it%27%27s%20a/b");
        assert_eq!(path_literal("it's a"), "'it%27%27s%20a'");
    }
}
