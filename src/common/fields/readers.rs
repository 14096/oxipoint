//! Typed readers for the column values of list items.

use serde_json::{Map, Value};

use super::*;

pub(crate) type Columns = Map<String, Value>;

pub(crate) fn text(m: &Columns, col: &str) -> Option<String> {
    m.get(col)?.as_str().map(str::to_owned)
}

pub(crate) fn number_of(m: &Columns, col: &str) -> Option<f64> {
    m.get(col)?.as_f64()
}

pub(crate) fn bool_of(m: &Columns, col: &str) -> Option<bool> {
    m.get(col)?.as_bool()
}

pub(crate) fn datetime(m: &Columns, col: &str) -> Option<DateTime> {
    DateTime::parse(m.get(col)?.as_str()?)
}

fn int(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.trim().parse().ok())
}

fn shown(o: &Columns) -> Option<String> {
    ["LookupValue", "Title", "Name"]
        .iter()
        .find_map(|k| o.get(*k)?.as_str().map(str::to_owned))
}

fn id_and_value(m: &Columns, col: &str) -> Option<(i64, Option<String>)> {
    let display = |m: &Columns| match m.get(col) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Object(o)) => shown(o),
        _ => None,
    };
    for key in [format!("{col}LookupId"), format!("{col}Id")] {
        if let Some(id) = m.get(&key).and_then(int) {
            return Some((id, display(m)));
        }
    }
    let o = m.get(col)?.as_object()?;
    let id = ["Id", "LookupId", "ID"]
        .iter()
        .find_map(|k| o.get(*k).and_then(int))?;
    Some((id, shown(o)))
}

pub(crate) fn lookup(m: &Columns, col: &str) -> Option<Lookup> {
    id_and_value(m, col).map(|(id, value)| Lookup { id, value })
}

pub(crate) fn person(m: &Columns, col: &str) -> Option<Person> {
    id_and_value(m, col).map(|(id, name)| Person { id, name })
}

pub(crate) fn url(m: &Columns, col: &str) -> Option<UrlValue> {
    let o = m.get(col)?.as_object()?;
    Some(UrlValue {
        address: o.get("Url")?.as_str()?.to_owned(),
        description: o
            .get("Description")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

pub(crate) fn taxonomy(m: &Columns, col: &str) -> Option<Taxonomy> {
    let o = m.get(col)?.as_object()?;
    Some(Taxonomy {
        label: o.get("Label")?.as_str()?.to_owned(),
        term_guid: o.get("TermGuid").and_then(Value::as_str).map(str::to_owned),
    })
}

/// Adds the typed readers to an item type; `$cols` yields its `Option<&Map<String, Value>>`.
macro_rules! item_readers {
    ($ty:ty, $s:ident => $cols:expr) => {
        impl $ty {
            /// Reads a text column; `None` when missing or not text.
            pub fn text(&self, column: &str) -> Option<String> {
                let $s = self;
                $crate::fields::text($cols?, column)
            }
            /// Reads a number column; `None` when missing or not a number.
            pub fn number(&self, column: &str) -> Option<f64> {
                let $s = self;
                $crate::fields::number_of($cols?, column)
            }
            /// Reads a boolean column; `None` when missing or not a boolean.
            pub fn bool(&self, column: &str) -> Option<bool> {
                let $s = self;
                $crate::fields::bool_of($cols?, column)
            }
            /// Reads a date-time column holding ISO 8601 text.
            pub fn datetime(&self, column: &str) -> Option<$crate::fields::DateTime> {
                let $s = self;
                $crate::fields::datetime($cols?, column)
            }
            /// Reads a hyperlink column.
            pub fn url(&self, column: &str) -> Option<$crate::fields::UrlValue> {
                let $s = self;
                $crate::fields::url($cols?, column)
            }
            /// Reads a lookup column (`<Column>Id`, `<Column>LookupId` or an expanded object).
            pub fn lookup(&self, column: &str) -> Option<$crate::fields::Lookup> {
                let $s = self;
                $crate::fields::lookup($cols?, column)
            }
            /// Reads a person or group column.
            pub fn person(&self, column: &str) -> Option<$crate::fields::Person> {
                let $s = self;
                $crate::fields::person($cols?, column)
            }
            /// Reads a managed metadata column holding a single term.
            pub fn taxonomy(&self, column: &str) -> Option<$crate::fields::Taxonomy> {
                let $s = self;
                $crate::fields::taxonomy($cols?, column)
            }
        }
    };
}
#[allow(unused_imports)]
pub(crate) use item_readers;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cols(v: Value) -> Columns {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn readers_return_none_for_missing_and_wrong_kind() {
        let m = cols(json!({"Title":"x","N":5,"Done":false}));
        assert_eq!(text(&m, "Title").as_deref(), Some("x"));
        assert_eq!(text(&m, "Missing"), None);
        assert_eq!(number_of(&m, "Title"), None);
        assert_eq!(text(&m, "N"), None);
        assert_eq!(number_of(&m, "N"), Some(5.0));
        assert_eq!(bool_of(&m, "Done"), Some(false));
        assert_eq!(bool_of(&m, "N"), None);
        assert!(datetime(&m, "Title").is_none());
        assert!(lookup(&m, "Title").is_none() && url(&m, "Title").is_none());
        assert!(person(&m, "Missing").is_none() && taxonomy(&m, "N").is_none());
    }

    #[test]
    fn lookup_and_person_readers_accept_both_back_ends() {
        let sp = cols(json!({"ProjectId":3,"Project":{"Id":3,"Title":"Apollo"}}));
        let l = lookup(&sp, "Project").unwrap();
        assert_eq!((l.id, l.value.as_deref()), (3, Some("Apollo")));
        let g = cols(json!({"ProjectLookupId":"7","Project":"Gemini"}));
        let l = lookup(&g, "Project").unwrap();
        assert_eq!((l.id, l.value.as_deref()), (7, Some("Gemini")));
        let expanded = cols(json!({"Author":{"Id":9,"Title":"Ann"}}));
        let p = person(&expanded, "Author").unwrap();
        assert_eq!((p.id, p.name.as_deref()), (9, Some("Ann")));
        assert_eq!(
            person(&cols(json!({"AuthorLookupId":"4"})), "Author")
                .unwrap()
                .id,
            4
        );
    }

    #[test]
    fn url_and_taxonomy_readers() {
        let m = cols(
            json!({"Link":{"Url":"https://x","Description":"X"},"Dept":{"Label":"HR","TermGuid":"g","WssId":-1}}),
        );
        let u = url(&m, "Link").unwrap();
        assert_eq!(
            (u.address.as_str(), u.description.as_deref()),
            ("https://x", Some("X"))
        );
        let t = taxonomy(&m, "Dept").unwrap();
        assert_eq!(
            (t.label.as_str(), t.term_guid.as_deref()),
            ("HR", Some("g"))
        );
    }

    #[test]
    fn datetime_reader_parses_iso_values() {
        let m = cols(json!({"Due":"2030-01-02T03:04:05Z"}));
        assert_eq!(datetime(&m, "Due").unwrap().year, 2030);
    }
}
