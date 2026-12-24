//! The form translates the store's messages by pattern (`app/field-errors.ts`): a message reworded on one side only would show up in English.
mod common;
use laravel::db;
use saola_admin::resource::{Actor, AdminError, Field, Kind, Resource, ResourceStore, RevisionKey, create_resource_events_table};
use serde_json::json;

#[tokio::test]
async fn every_message_of_the_store_has_one_translation_key() {
    let ts = include_str!("../resources/saola/admin/app/field-errors.ts");
    let patterns: Vec<(regex::Regex, &str)> = ts.lines().filter_map(|l| {
        let (pattern, key) = l.trim().strip_prefix("[/")?.rsplit_once("/, '")?;
        Some((regex::Regex::new(pattern).unwrap(), key.strip_suffix("'],").unwrap()))
    }).collect();
    let key_of = |message: &str| {
        let hits: Vec<_> = patterns.iter().filter(|(p, _)| p.is_match(message)).map(|(_, k)| *k).collect();
        assert_eq!(hits.len(), 1, "«{message}» matches {hits:?}");
        hits[0]
    };

    let r = Resource::new("things", "things", "Things").int_id()
        .field(Field::new("a", Kind::Text).required())
        .field(Field::new("b", Kind::Text).max(2))
        .field(Field::new("c", Kind::Text).min(3))
        .field(Field::new("d", Kind::Int).max(9))
        .field(Field::new("e", Kind::Int).min(-1))
        .field(Field::new("f", Kind::Text).regex("^[a-z]+$"))
        .field(Field::new("g", Kind::Int))
        .field(Field::new("h", Kind::Text).unique());
    let app = common::configure().with_services(|app| { app.instance(RevisionKey::new("test-key")); }).create();
    app.scope(async || {
        db::transaction(async |tx| { create_resource_events_table(tx).await?; tx.schema().create("things", |t| {
            t.id(); t.string("a");
            for c in ["b", "c", "f", "h"] { t.string(c).nullable(); }
            for c in ["d", "e", "g"] { t.big_integer(c).nullable(); }
        }).await }).await.unwrap();
        let create = async |v: serde_json::Value| ResourceStore.create(&r, v.as_object().unwrap(), &Actor::new("test", 1), &laravel::str::uuid().to_string()).await;
        let messages = |e: AdminError| match e { AdminError::Validation(v) => v, e => panic!("{e}") };

        let bad = messages(create(json!({"a": "", "b": "xyz", "c": "x", "d": 10, "e": -2, "f": "1", "g": "x"})).await.unwrap_err());
        let keys: Vec<_> = bad.iter().map(|(f, m)| (f.as_str(), key_of(m))).collect();
        assert_eq!(keys, [("a", "required"), ("b", "max_characters"), ("c", "min_characters"), ("d", "max_value"), ("e", "min_value"), ("f", "format"), ("g", "invalid")]);

        create(json!({"a": "1", "h": "same"})).await.unwrap();
        let taken = messages(create(json!({"a": "2", "h": "same"})).await.unwrap_err());
        assert_eq!(key_of(&taken[0].1), "taken");
    }).await;
}
