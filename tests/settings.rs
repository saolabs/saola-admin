use laravel::Application;
use laravel::config::database::ConnectionConfig;
use laravel::db::{self, values};
use saola_admin::settings::{
    FieldKind, SettingsError, SettingsField, SettingsGroup, SettingsPatch, SettingsRegistry,
    SettingsStore, create_settings_table,
};
use serde_json::json;

#[tokio::test]
async fn revises_php_documents_and_projects_localized_public_values() {
    let app = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(|config, _| {
            let mut connection = ConnectionConfig::new("sqlite::memory:");
            connection.max_connections = 1;
            config.database.default = "app".into();
            config.database.add_connection("app", connection);
        })
        .create();

    let store = SettingsStore::new(["en", "vi"], "vi").unwrap();
    let mut title = SettingsField::new(FieldKind::Text { max_length: 30 }, "VN360Plus");
    title.localized = true;
    title.public = true;
    let draft = SettingsField::new(FieldKind::Boolean, false);
    let group =
        SettingsGroup::new("website", 1, [("title", title.clone()), ("draft", draft)]).unwrap();

    app.scope(async || {
        db::transaction(async |tx| create_settings_table(tx).await).await.unwrap();
        db::table("saola_settings")
            .insert(values! {
                group_key: "website",
                schema_version: 1,
                revision: 0_i64,
                document: r#"{"values":{"draft":true,"dormant":"keep"},"localized":[]}"#,
            })
            .await
            .unwrap();

        assert_eq!(store.read(&group).await.unwrap().values["draft"], true);
        let patch: SettingsPatch =
            serde_json::from_value(json!({"localized":{"vi":{"title":"Tiếng Việt"}}})).unwrap();
        let updated = store.update(&group, 0, patch.clone()).await.unwrap();
        assert_eq!(updated.revision, 1);
        assert!(!updated.values.contains_key("dormant"));
        assert!(matches!(store.update(&group, 0, patch).await, Err(SettingsError::Conflict)));

        let public = store.values(&group, Some("en"), true).await.unwrap();
        assert_eq!(public, [("title".into(), json!("Tiếng Việt"))].into());
        let patch = serde_json::from_value(json!({"localized":{"en":{"title":""}}})).unwrap();
        store.update(&group, 1, patch).await.unwrap();
        assert_eq!(store.values(&group, Some("en"), true).await.unwrap()["title"], "");

        let patch = serde_json::from_value(json!({"values":{"title":"wrong section"}})).unwrap();
        assert!(matches!(store.update(&group, 2, patch).await, Err(SettingsError::InvalidPatch(_))));
        let changed_schema = SettingsGroup::new("website", 2, [("title", title)]).unwrap();
        assert!(matches!(store.read(&changed_schema).await, Err(SettingsError::SchemaVersion(_))));

        let document = db::table("saola_settings").value::<String>("document").await.unwrap().unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&document).unwrap()["values"]["dormant"], "keep");
    })
    .await;
}

#[test]
fn validates_registry_defaults_and_rejects_duplicate_groups() {
    assert!(matches!(
        SettingsGroup::new("display", 1, [("count", SettingsField::new(
            FieldKind::Integer { min: 1, max: 100 }, 0,
        ))]),
        Err(SettingsError::InvalidSchema(_))
    ));
    let group = SettingsGroup::new(
        "display",
        1,
        [("compact", SettingsField::new(FieldKind::Boolean, false))],
    ).unwrap();
    let mut registry = SettingsRegistry::default();
    registry.register(group.clone()).unwrap();
    assert!(matches!(registry.register(group), Err(SettingsError::DuplicateGroup(_))));
}
