//! The panel translates the server's messages by pattern (`app/field-errors.ts`): a message reworded on one side only would show up in English.
mod common;
use laravel::db;
use saola_admin::resource::{Actor, AdminError, Field, Kind, Resource, ResourceStore, RevisionKey, create_resource_events_table};
use serde_json::json;

fn key_of(message: &str) -> &'static str {
    let ts = include_str!("../resources/saola/admin/app/field-errors.ts");
    let hits: Vec<_> = ts.lines().filter_map(|l| {
        let (pattern, key) = l.trim().strip_prefix("[/")?.rsplit_once("/, '")?;
        regex::Regex::new(&pattern.replace("\\/", "/")).unwrap().is_match(message).then(|| key.strip_suffix("'],").unwrap())
    }).collect();
    assert_eq!(hits.len(), 1, "«{message}» matches {hits:?}");
    hits[0]
}

/// The other modules write their refusals in place, so their source is read: each one a person can meet has a translation.
/// Skipped are fields only a hand-made API request gets wrong.
#[test]
fn every_refusal_of_the_other_modules_has_one_translation_key() {
    let call = regex::Regex::new(r#"(?:bad|fail)\((?:"(\w+)"|\w+), (?:&format!\()?"([^"]+)""#).unwrap();
    let api_only = ["body", "revision", "requestId", "exportBatch", "publish"];
    let shapes = ["Cần danh sách ngôn ngữ.", "Cần cờ bật/tắt dạng đúng/sai.", "Cần nội dung JSON.", "Chỉ sửa được tiêu đề, văn bản thay thế, chú thích."];
    for (source, screen, least) in [
        (include_str!("../src/media.rs"), "media.errors.", 6),
        (include_str!("../src/language.rs"), "languages.errors.", 10),
        (include_str!("../src/manager.rs"), "resource.errors.", 1),
    ] {
        let mut found = 0;
        for c in call.captures_iter(source) {
            if c.get(1).is_some_and(|f| api_only.contains(&f.as_str())) || shapes.contains(&&c[2]) {
                continue;
            }
            let key = key_of(&c[2].replace("{path}", "app.title"));
            assert!(key.starts_with(screen) || key == "resource.errors.invalid", "{} → {key}", &c[2]);
            found += 1;
        }
        assert!(found >= least, "{screen} only {found}");
    }
    use saola_kit::i18n::I18nError as E;
    for e in [E::MaxDepthExceeded, E::InvalidSegment("a".into()), E::KeyTooLong("a".into()), E::ConflictingPath("a".into()), E::JsonTooLarge, E::TooManyKeys, E::DuplicateJsonKey("a".into()), E::InvalidJson("x".into())] {
        assert!(key_of(&e.to_string()).starts_with("languages.errors."));
    }
}

#[tokio::test]
async fn every_message_of_the_store_has_one_translation_key() {
    let key_of = |message: &str| key_of(message).strip_prefix("resource.errors.").unwrap();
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
