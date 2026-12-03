use laravel::Application;
use laravel::auth::{Authenticatable, RememberToken};
use laravel::config::database::ConnectionConfig;
use laravel::db::{self, values};
use laravel::hash::PasswordHash;
use laravel::model::{create, model};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use saola_admin::settings::{
    FieldKind, SettingsAuthorizer, SettingsField, SettingsGroup, SettingsRegistry, SettingsStore,
    create_settings_table, mount_routes,
};
use serde_json::json;

#[model(table = "users")]
#[derive(Authenticatable)]
struct TestUser {
    id: i64,
    name: String,
    email: String,
    #[serde(skip)]
    password: PasswordHash,
    #[serde(skip)]
    remember_token: Option<RememberToken>,
    created_at: Timestamp,
    updated_at: Timestamp,
}

fn test_registry() -> SettingsRegistry {
    let mut registry = SettingsRegistry::default();

    let mut title = SettingsField::new(FieldKind::Text { max_length: 80 }, "VN360Plus");
    title.localized = true;
    title.public = true;

    let mut tagline = SettingsField::new(FieldKind::Text { max_length: 16_384 }, "");
    tagline.localized = true;

    let maintenance = SettingsField::new(FieldKind::Boolean, false);

    registry
        .register(
            SettingsGroup::new(
                "website",
                1,
                [
                    ("title", title),
                    ("tagline", tagline),
                    ("maintenance", maintenance),
                ],
            )
            .unwrap(),
        )
        .unwrap();

    registry
        .register(
            SettingsGroup::new(
                "system-display",
                1,
                [(
                    "items_per_page",
                    SettingsField::new(FieldKind::Integer { min: 1, max: 100 }, 20),
                )],
            )
            .unwrap(),
        )
        .unwrap();

    registry
}

async fn setup_app(with_authorizer: bool) -> (Application, TestUser, TestUser, TestUser) {
    let registry = test_registry();
    let store = SettingsStore::new(["en", "vi"], "vi").unwrap();

    let builder = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(|config, _| {
            let mut connection = ConnectionConfig::new("sqlite::memory:");
            connection.max_connections = 1;
            config.database.default = "app".into();
            config.database.add_connection("app", connection);
        })
        .with_auth(|auth, _| {
            auth.session::<laravel::model::Users<TestUser>>();
        })
        .with_services(move |app| {
            app.instance(registry.clone());
            app.instance(store.clone());
            if with_authorizer {
                app.instance(SettingsAuthorizer::<TestUser>::new(
                    |user, group| {
                        let email = user.email.clone();
                        let group = group.to_owned();
                        async move {
                            Ok(match email.as_str() {
                                "admin@example.com" => true,
                                "reader@example.com" => group == "website",
                                _ => false,
                            })
                        }
                    },
                    |user, _group| {
                        let email = user.email.clone();
                        async move { Ok(email == "admin@example.com") }
                    },
                ));
            }
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.prefix("/api").group(|api| {
                    mount_routes::<TestUser>(api);
                });
            });
        });

    let app = builder.create();

    let (admin, reader, outsider) = app
        .scope(async || {
            db::transaction(async |tx| {
                tx.schema()
                    .create("users", |table| {
                        table.id();
                        table.string("name");
                        table.string("email").unique();
                        table.string("password");
                        table.remember_token();
                        table.timestamps();
                    })
                    .await?;
                create_settings_table(tx).await?;
                Ok(())
            })
            .await?;

            let admin = create!(TestUser {
                name: "Admin",
                email: "admin@example.com",
                password: "secret",
            })
            .await?;
            let reader = create!(TestUser {
                name: "Reader",
                email: "reader@example.com",
                password: "secret",
            })
            .await?;
            let outsider = create!(TestUser {
                name: "Outsider",
                email: "outsider@example.com",
                password: "secret",
            })
            .await?;

            Ok::<_, laravel::Error>((admin, reader, outsider))
        })
        .await
        .unwrap();

    (app, admin, reader, outsider)
}

#[tokio::test]
async fn settings_http_enforces_auth_headers_validation_conflicts_and_empty_strings() {
    let (app, admin, reader, outsider) = setup_app(true).await;

    // Guest -> 401
    app.get("/api/settings").await.assert_unauthorized();
    app.get("/api/settings/website").await.assert_unauthorized();
    app.put("/api/settings/website")
        .json(json!({ "revision": 0, "patch": { "values": { "maintenance": true } } }))
        .await
        .assert_unauthorized();

    // Outsider -> 403 on show/update and empty list on index
    let outsider_list = app.get("/api/settings").acting_as(&outsider).await;
    outsider_list.assert_ok();
    assert_eq!(outsider_list.json()["data"].as_array().unwrap().len(), 0);

    app.get("/api/settings/website")
        .acting_as(&outsider)
        .await
        .assert_forbidden();

    // Reader can only see `website` with `canUpdate: false`, forbidden on `system-display` and PUT
    let reader_list = app.get("/api/settings").acting_as(&reader).await;
    reader_list.assert_ok();
    let groups = reader_list.json()["data"].as_array().unwrap().clone();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["group"], "website");
    assert_eq!(groups[0]["canUpdate"], false);
    assert_eq!(groups[0]["localized"], true);

    let reader_show = app.get("/api/settings/website").acting_as(&reader).await;
    reader_show
        .assert_ok()
        .assert_header("cache-control", "private, no-store");
    let show_json = reader_show.json();
    assert_eq!(show_json["canUpdate"], false);
    assert_eq!(show_json["data"]["revision"], 0);
    assert_eq!(show_json["schema"]["key"], "website");
    assert_eq!(show_json["schema"]["fields"]["title"]["type"], "text");
    assert_eq!(show_json["schema"]["fields"]["title"]["maxLength"], 80);

    app.get("/api/settings/system-display")
        .acting_as(&reader)
        .await
        .assert_forbidden();

    app.put("/api/settings/website")
        .acting_as(&reader)
        .json(json!({ "revision": 0, "patch": { "values": { "maintenance": true } } }))
        .await
        .assert_forbidden();

    // Unknown group -> 404
    app.get("/api/settings/missing")
        .acting_as(&admin)
        .await
        .assert_not_found();

    // Non-JSON Content-Type -> 415
    app.put("/api/settings/website")
        .acting_as(&admin)
        .header("content-type", "text/plain")
        .body("not-json")
        .await
        .assert_status(415);

    // Payload > 64 KiB -> 413
    let huge = "a".repeat(66_000);
    app.put("/api/settings/website")
        .acting_as(&admin)
        .header("content-type", "application/json")
        .body(format!(
            r#"{{"revision":0,"patch":{{"localized":{{"vi":{{"tagline":"{huge}"}}}}}}}}"#
        ))
        .await
        .assert_status(413);

    // Unknown field / negative revision / wrong type / localized on shared -> 422
    app.put("/api/settings/website")
        .acting_as(&admin)
        .json(json!({ "revision": 0, "patch": { "values": { "maintenance": true } }, "extra": 1 }))
        .await
        .assert_status(422);

    app.put("/api/settings/website")
        .acting_as(&admin)
        .json(json!({ "revision": -1, "patch": { "values": { "maintenance": true } } }))
        .await
        .assert_status(422);

    app.put("/api/settings/website")
        .acting_as(&admin)
        .json(json!({ "revision": 0, "patch": { "values": { "maintenance": "yes" } } }))
        .await
        .assert_status(422);

    app.put("/api/settings/system-display")
        .acting_as(&admin)
        .json(json!({ "revision": 0, "patch": { "localized": { "vi": { "items_per_page": 10 } } } }))
        .await
        .assert_status(422);

    // Valid PUT preserving intentional empty string ""
    let updated = app
        .put("/api/settings/website")
        .acting_as(&admin)
        .json(json!({
            "revision": 0,
            "patch": {
                "values": { "maintenance": true },
                "localized": {
                    "vi": { "title": "Trang chủ" },
                    "en": { "title": "" }
                }
            }
        }))
        .await;
    updated
        .assert_ok()
        .assert_header("cache-control", "private, no-store");
    let updated_json = updated.json();
    assert_eq!(updated_json["canUpdate"], true);
    assert_eq!(updated_json["data"]["revision"], 1);
    assert_eq!(updated_json["data"]["values"]["maintenance"], true);
    assert_eq!(updated_json["data"]["localized"]["vi"]["title"], "Trang chủ");
    assert_eq!(updated_json["data"]["localized"]["en"]["title"], "");

    // Stale revision -> 409
    app.put("/api/settings/website")
        .acting_as(&admin)
        .json(json!({ "revision": 0, "patch": { "values": { "maintenance": false } } }))
        .await
        .assert_status(409);

    // Schema version mismatch in DB -> 409 on read & write
    app.scope(async || {
        db::table("saola_settings")
            .filter(db::col("group_key").eq("website"))
            .update(values! { schema_version: 99 })
            .await
    })
    .await
    .unwrap();

    app.get("/api/settings/website")
        .acting_as(&admin)
        .await
        .assert_status(409);
    app.put("/api/settings/website")
        .acting_as(&admin)
        .json(json!({ "revision": 1, "patch": { "values": { "maintenance": false } } }))
        .await
        .assert_status(409);
}

#[tokio::test]
async fn settings_http_is_fail_closed_when_authorizer_missing() {
    let (app, admin, _, _) = setup_app(false).await;
    app.get("/api/settings/website")
        .acting_as(&admin)
        .await
        .assert_forbidden();
    app.put("/api/settings/website")
        .acting_as(&admin)
        .json(json!({ "revision": 0, "patch": { "values": { "maintenance": true } } }))
        .await
        .assert_forbidden();
}

#[tokio::test]
async fn settings_service_provider_and_structured_json_content_type_work() {
    let group = SettingsGroup::new(
        "website",
        1,
        [(
            "maintenance",
            SettingsField::new(FieldKind::Boolean, false),
        )],
    )
    .unwrap();

    let app = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(|config, _| {
            let mut connection = ConnectionConfig::new("sqlite::memory:");
            connection.max_connections = 1;
            config.database.default = "app".into();
            config.database.add_connection("app", connection);
        })
        .with_providers(move |providers| {
            providers.add(
                saola_admin::SettingsServiceProvider::new()
                    .with_group(group)
                    .unwrap(),
            );
        })
        .with_auth(|auth, _| {
            auth.session::<laravel::model::Users<TestUser>>();
        })
        .with_services(|app| {
            app.instance(SettingsAuthorizer::<TestUser>::new(
                |_, _| async { Ok(true) },
                |_, _| async { Ok(true) },
            ));
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.prefix("/api").group(|api| {
                    mount_routes::<TestUser>(api);
                });
            });
        })
        .create();

    let admin = app
        .scope(async || {
            db::transaction(async |tx| {
                tx.schema()
                    .create("users", |table| {
                        table.id();
                        table.string("name");
                        table.string("email").unique();
                        table.string("password");
                        table.string("remember_token").nullable();
                        table.timestamps();
                    })
                    .await?;
                create_settings_table(tx).await
            })
            .await?;

            create!(TestUser {
                name: "Admin",
                email: "admin@example.com",
                password: "secret",
            })
            .await
        })
        .await
        .unwrap();

    app.put("/api/settings/website")
        .acting_as(&admin)
        .header("content-type", "application/+json")
        .body(r#"{"revision":0,"patch":{"values":{"maintenance":true}}}"#)
        .await
        .assert_status(415);

    app.put("/api/settings/website")
        .acting_as(&admin)
        .header("content-type", "application/vnd.saola+json; charset=utf-8")
        .body(r#"{"revision":0,"patch":{"values":{"maintenance":true}}}"#)
        .await
        .assert_ok();
}
