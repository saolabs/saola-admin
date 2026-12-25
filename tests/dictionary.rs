//! `GET {prefix}/_dictionary/{locale}` on a database nobody has seeded yet, and once it has languages.
mod common;
use std::collections::BTreeMap;
use std::sync::Arc;

use laravel::db::{self, values};
use laravel::prelude::*;
use laravel::testing::prelude::*;
use saola_admin::language;
use saola_admin::panel::{Account, AdminHost, Locales, MenuEntry, SettingsEntry};
use saola_admin::resource::Op;
use saola_kit::i18n::{ClientCatalogs, FileLanguageStore, TextResolver};
use serde_json::Value;

#[derive(Clone)]
struct Host;

impl AdminHost for Host {
    type User = ();
    async fn can_access(&self, _: &()) -> laravel::Result<bool> {
        Ok(true)
    }
    async fn can(&self, _: &(), _: &[&str], _: Op) -> laravel::Result<bool> {
        Ok(true)
    }
    fn menu(&self) -> Vec<MenuEntry> {
        vec![]
    }
    fn settings_entries(&self) -> Vec<SettingsEntry> {
        vec![]
    }
    async fn account(&self, _: &()) -> laravel::Result<Account> {
        Ok(Account::default())
    }
    async fn locales(&self) -> laravel::Result<Locales> {
        Ok(Locales { default: "vi".into(), list: vec![("vi".into(), "Tiếng Việt".into()), ("en".into(), "English".into())] })
    }
    async fn render(&self, _: &Request, _: &(), _: &str, _: &str, _: Value) -> laravel::Result<Response> {
        Err(laravel::abort(404))
    }
    fn actor(&self, _: &()) -> String {
        String::new()
    }
}

#[tokio::test]
async fn an_empty_database_serves_the_projects_languages_from_the_files() {
    let dir = std::env::temp_dir().join(format!("saola-dict-{}", laravel::str::uuid()));
    for (locale, word) in [("vi", "Lưu"), ("en", "Save"), ("fr", "Enregistrer")] {
        std::fs::create_dir_all(dir.join(locale)).unwrap();
        std::fs::write(dir.join(locale).join("admin.json"), format!(r#"{{"save":"{word}"}}"#)).unwrap();
    }
    let catalogs = ClientCatalogs::new(TextResolver::new(Arc::new(FileLanguageStore::new(&dir)), "vi", "vi"), BTreeMap::new()).with_contexts(["admin"]);
    let app = common::configure()
        .with_services(move |app| {
            app.instance(catalogs.clone());
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/admin/_dictionary/{locale}", async |Params(locale): Params<String>, request: Request| {
                    language::dictionary(&Host, &(), &locale, &request).await
                });
            });
        })
        .create();
    app.scope(async || {
        db::transaction(async |tx| {
            tx.schema().create("saola_locales", |t| {
                t.string("code").primary();
                t.big_integer("published_revision").default(0);
                t.string("name").nullable();
                t.string("country").nullable();
                t.string("currency").nullable();
            }).await?;
            tx.schema().create("saola_language_settings", |t| {
                t.big_integer("id").primary();
                t.big_integer("revision");
                t.text("document");
            }).await
        }).await
    }).await.unwrap();

    let en = app.get("/admin/_dictionary/en").await;
    en.assert_ok();
    assert_eq!(en.json()["messages"]["admin"]["save"], "Save");
    // a language the project does not offer stays closed, even with files for it
    app.get("/admin/_dictionary/fr").await.assert_not_found();

    // once the database has languages, its policy decides
    app.scope(async || {
        db::table("saola_locales").insert(values! { code: "vi", published_revision: 1, name: "Tiếng Việt" }).await?;
        Ok::<_, laravel::Error>(())
    }).await.unwrap();
    app.get("/admin/_dictionary/vi").await.assert_ok();
    app.get("/admin/_dictionary/en").await.assert_not_found();
    std::fs::remove_dir_all(dir).unwrap();
}
