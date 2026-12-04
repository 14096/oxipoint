use super::*;

fn both(f: &Fields) -> (Value, Value) {
    (
        serde_json::to_value(f.for_sharepoint()).unwrap(),
        serde_json::to_value(f.for_graph()).unwrap(),
    )
}

#[test]
fn primitives_are_identical_on_both_targets() {
    let f = Fields::new()
        .text("Title", "a")
        .number("N", 2.5)
        .bool("Done", true)
        .datetime("Due", "2030-01-02T03:04:05Z")
        .choice("Status", "Open");
    let (sp, g) = both(&f);
    assert_eq!(sp, g);
    assert_eq!(
        sp,
        json!({"Title":"a","N":2.5,"Done":true,"Due":"2030-01-02T03:04:05Z","Status":"Open"})
    );
}

#[test]
fn lookup_and_person_forms() {
    let f = Fields::new().lookup("Project", 3).person("Owner", 9);
    let (sp, g) = both(&f);
    assert_eq!(sp, json!({"ProjectId":3,"OwnerId":9}));
    assert_eq!(g, json!({"ProjectLookupId":"3","OwnerLookupId":"9"}));
}

#[test]
fn multi_lookup_and_multi_person_forms() {
    let f = Fields::new()
        .multi_lookup("P", vec![1, 2])
        .multi_person("O", vec![4]);
    let (sp, g) = both(&f);
    assert_eq!(
        sp["PId"],
        json!({"__metadata":{"type":"Collection(Edm.Int32)"},"results":[1,2]})
    );
    assert_eq!(sp["OId"]["results"], json!([4]));
    assert_eq!(g["PLookupId@odata.type"], "Collection(Edm.String)");
    assert_eq!(g["PLookupId"], json!(["1", "2"]));
    assert_eq!(g["OLookupId"], json!(["4"]));
}

#[test]
fn multi_choice_uses_collection_form() {
    let f = Fields::new().multi_choice("Tags", vec!["a".into(), "b".into()]);
    let (sp, g) = both(&f);
    assert_eq!(
        sp["Tags"],
        json!({"__metadata":{"type":"Collection(Edm.String)"},"results":["a","b"]})
    );
    assert_eq!(
        g,
        json!({"Tags@odata.type":"Collection(Edm.String)","Tags":["a","b"]})
    );
}

#[test]
fn url_forms() {
    let f = Fields::new().url("Link", "https://x", Some("X"));
    let (sp, g) = both(&f);
    assert_eq!(
        sp["Link"],
        json!({"__metadata":{"type":"SP.FieldUrlValue"},"Url":"https://x","Description":"X"})
    );
    assert_eq!(g["Link"], json!({"Url":"https://x","Description":"X"}));
    let (_, g) = both(&Fields::new().url("Link", "https://x", None));
    assert_eq!(g["Link"]["Description"], "https://x");
}

#[test]
fn taxonomy_single_on_sharepoint_only() {
    let f = Fields::new().taxonomy("Dept", "HR", "guid-1");
    let sp = serde_json::to_value(f.for_sharepoint()).unwrap();
    assert_eq!(sp["Dept"]["TermGuid"], "guid-1");
    assert_eq!(sp["Dept"]["WssId"], -1);
    assert!(serde_json::to_value(f.for_graph()).is_err());
}

#[test]
fn unsupported_kinds_fail_and_name_the_column() {
    let f = Fields::new().push(
        "Dept",
        FieldValue::MultiTaxonomy(vec![("a".into(), "g".into())]),
    );
    for t in [Target::SharePoint, Target::Graph] {
        let e = f.to_value(t).unwrap_err();
        assert!(matches!(e, Error::Config(ref m) if m.contains("Dept")));
    }
    assert!(serde_json::to_value(f.for_sharepoint()).is_err());
    let nan = Fields::new().number("N", f64::NAN);
    assert!(nan.to_value(Target::Graph).is_err());
}

#[test]
fn later_value_replaces_earlier() {
    let f = Fields::new().text("A", "1").text("A", "2");
    assert_eq!(f.to_value(Target::Graph).unwrap(), json!({"A":"2"}));
    assert!(!f.is_empty() && Fields::new().is_empty());
}

#[test]
fn form_values_are_text() {
    let f = Fields::new()
        .text("Title", "t")
        .bool("Done", true)
        .number("N", 3.0)
        .lookup("P", 4)
        .multi_choice("Tags", vec!["a".into(), "b".into()])
        .taxonomy("Dept", "HR", "g");
    let v: std::collections::HashMap<_, _> = f.form_values().unwrap().into_iter().collect();
    assert_eq!(v["Done"], "1");
    assert_eq!(v["N"], "3");
    assert_eq!(v["P"], "4");
    assert_eq!(v["Tags"], ";#a;#b;#");
    assert_eq!(v["Dept"], "HR|g");
    assert!(Fields::new().person("O", 1).form_values().is_err());
}

#[test]
fn iso_date_times_parse() {
    let d = DateTime::parse("2024-02-29T10:30:15Z").unwrap();
    assert_eq!(
        (d.year, d.month, d.day, d.hour, d.minute, d.second),
        (2024, 2, 29, 10, 30, 15)
    );
    assert_eq!(d.unix_seconds(), 1_709_202_615);
    assert_eq!(d.to_string(), "2024-02-29T10:30:15Z");
    let z = DateTime::parse("1970-01-01T00:00:00.123+01:00").unwrap();
    assert_eq!(z.unix_seconds(), -3600);
    assert_eq!(z.to_string(), "1970-01-01T00:00:00+01:00");
    assert_eq!(
        DateTime::parse("2020-01-01T00:00:00")
            .unwrap()
            .offset_minutes,
        0
    );
    for bad in [
        "",
        "yesterday",
        "2020-13-01T00:00:00Z",
        "2020-01-01T25:00:00Z",
        "2020-01-01T00:00:00+1",
        "2020-01-01T00:00:00.Z",
    ] {
        assert!(DateTime::parse(bad).is_none(), "{bad}");
    }
}
