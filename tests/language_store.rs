mod common;
use laravel::db::{self, col, values};
use saola_admin::language::store::HybridStore;
use saola_kit::i18n::LanguageStore;

fn text(store: &HybridStore, key: &str) -> String {
    let messages = serde_json::to_value(store.snapshot("vi").messages).unwrap();
    messages["app"][key].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn files_seed_the_database_and_published_edits_win() {
    let dir = std::env::temp_dir().join(format!("saola-lang-{}", laravel::str::uuid()));
    std::fs::create_dir_all(dir.join("vi")).unwrap();
    let file = dir.join("vi/app.json");
    std::fs::write(&file, r#"{"a":"one","b":"two"}"#).unwrap();

    common::configure().create().scope(async || {
        db::transaction(async |tx| {
            tx.schema().create("saola_locales", |t| {
                t.string("code").primary();
                t.big_integer("published_revision").default(0);
                t.string("name").nullable();
            }).await?;
            tx.schema().create("saola_translation_keys", |t| {
                t.id();
                for c in ["path", "owner", "source_file", "source_locale", "source_text", "source_hash"] {
                    t.string(c);
                }
            }).await?;
            tx.schema().create("saola_translation_values", |t| {
                t.id();
                t.big_integer("key_id");
                t.string("locale");
                t.text("published_value").nullable();
                t.string("origin");
                t.string("seed_hash").nullable();
                t.boolean("needs_review");
            }).await
        }).await.unwrap();

        let store = HybridStore::new(&dir);
        let locales = [("vi", "Tiếng Việt"), ("en", "English")];
        assert_eq!(store.sync_from_files("vi", &locales).await.unwrap(), (2, 2));
        assert_eq!(store.sync_from_files("vi", &locales).await.unwrap(), (0, 0));

        db::table("saola_translation_values")
            .filter(col("published_value").eq("one"))
            .update(values! { published_value: "edited", origin: "import" })
            .await.unwrap();
        store.refresh().await.unwrap();
        assert_eq!(text(&store, "a"), "edited");
        assert_eq!(text(&store, "b"), "two");

        // rewording the files moves the seed value and keeps the human edit
        std::fs::write(&file, r#"{"a":"one!","b":"two!"}"#).unwrap();
        assert_eq!(store.sync_from_files("vi", &locales).await.unwrap(), (2, 1));
        let values: Vec<(Option<String>,)> = db::table("saola_translation_values").select(("published_value",)).order_by("key_id").get().await.unwrap();
        assert_eq!(values, [(Some("edited".into()),), (Some("two!".into()),)]);
        store.reset();
        Ok::<_, laravel::Error>(())
    }).await.unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}
