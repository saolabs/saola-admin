mod common;
use laravel::Application;
use laravel::auth::{Authenticatable, RememberToken};
use laravel::config::database::ConnectionConfig;
use laravel::db;
use laravel::hash::PasswordHash;
use laravel::model::{create, model};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use saola_admin::resource::{create_resource_events_table, RevisionKey, AdminRegistry, Field, Kind, Op, Resource, ResourceAuthorizer, mount_routes};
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

#[tokio::test]
async fn resource_api_gates_operations_and_runs_uuid_crud() {
    let mut registry = AdminRegistry::new();
    registry.register(
        Resource::new("categories", "categories", "Categories").uuid().timestamps().trash()
            .field(Field::new("name", Kind::Text).required().searchable().sortable())
            .field(Field::new("sort_order", Kind::Int).sortable()),
    ).unwrap();
    let reg = registry.clone();

    let app = common::configure()
        .with_auth(|auth, _| { auth.session::<laravel::model::Users<TestUser>>(); })
        .with_services(move |app| {
            app.instance(registry.clone());
            app.instance(RevisionKey::new("test-key"));
            // editors may do everything except purge; readers only read
            app.instance(ResourceAuthorizer::<TestUser>::new(|u, _res, op| {
                let email = u.email.clone();
                async move { Ok(match email.as_str() { "editor@x.io" => op != Op::Purge, "reader@x.io" => op == Op::Read, _ => false }) }
            }));
        })
        .with_routing(move |routing, _| {
            let reg = reg.clone();
            routing.web(move |route| { route.prefix("/admin").group(|r| mount_routes::<TestUser>(r, &reg)); });
        })
        .create();

    let (editor, reader) = app.scope(async || {
        db::transaction(async |tx| {
            create_resource_events_table(tx).await?;
            tx.schema().create("users", |t| { t.id(); t.string("name"); t.string("email").unique(); t.string("password"); t.remember_token(); t.timestamps(); }).await?;
            tx.schema().create("categories", |t| {
                t.uuid("id").primary(); t.string("name"); t.integer("sort_order").default(0);
                t.timestamps(); t.timestamp("deleted_at").nullable();
            }).await
        }).await?;
        let editor = create!(TestUser { name: "E", email: "editor@x.io", password: "pw" }).await?;
        let reader = create!(TestUser { name: "R", email: "reader@x.io", password: "pw" }).await?;
        Ok::<_, laravel::Error>((editor, reader))
    }).await.unwrap();

    let base = "/admin/categories/_api";
    app.get(base).await.assert_unauthorized();
    let rid = || laravel::str::uuid().to_string();
    let req = rid();
    let created = app.post(base).json(json!({"values": {"name": "Alpha", "sort_order": 2}, "requestId": req})).acting_as(&editor).await;
    created.assert_status(201);
    let id = created.json()["data"]["id"].as_str().unwrap().to_owned();
    assert_eq!(id.len(), 36);
    // replaying the same request returns the same record (200, replayed)
    let replay = app.post(base).json(json!({"values": {"name": "Alpha", "sort_order": 2}, "requestId": req})).acting_as(&editor).await;
    replay.assert_ok();
    assert_eq!((replay.json()["replayed"].clone(), replay.json()["data"]["id"].as_str().unwrap()), (json!(true), id.as_str()));
    app.post(base).json(json!({"values": {"name": "Other"}, "requestId": req})).acting_as(&editor).await.assert_status(409);

    app.post(base).json(json!({"values": {"name": "x"}, "requestId": rid()})).acting_as(&reader).await.assert_forbidden();
    app.post(base).json(json!({"values": {"sort_order": 1}, "requestId": rid()})).acting_as(&editor).await.assert_status(422);
    app.post(base).json(json!({"values": {"name": "y"}})).acting_as(&editor).await.assert_status(422); // requestId required

    let list = app.get(format!("{base}?q=alp")).acting_as(&reader).await;
    list.assert_ok().assert_header("cache-control", "private, no-store");
    assert_eq!(list.json()["meta"]["total"], 1);
    let rev = |app: &Application, user: &TestUser| {
        let (app, id, user) = (app.clone(), id.clone(), user.clone());
        async move { app.get(format!("{base}/{id}")).acting_as(&user).await.json()["data"]["revision"].as_str().unwrap().to_owned() }
    };
    let v1 = rev(&app, &reader).await;
    assert_eq!(list.json()["data"][0]["revision"], v1.as_str());

    // a stale revision is a 409 and writes nothing
    app.put(format!("{base}/{id}")).json(json!({"values": {"name": "Beta"}, "revision": v1})).acting_as(&editor).await.assert_ok();
    app.put(format!("{base}/{id}")).json(json!({"values": {"name": "Stale"}, "revision": v1})).acting_as(&editor).await.assert_status(409);
    assert_eq!(app.get(format!("{base}/{id}")).acting_as(&reader).await.json()["data"]["name"], "Beta");
    let v2 = rev(&app, &reader).await;
    assert_ne!(v1, v2);

    app.delete(format!("{base}/{id}?revision={v1}")).acting_as(&editor).await.assert_status(409);
    app.delete(format!("{base}/{id}?revision={v2}")).acting_as(&editor).await.assert_ok();
    assert_eq!(app.get(base).acting_as(&reader).await.json()["meta"]["total"], 0);
    assert_eq!(app.get(format!("{base}?trashed=true")).acting_as(&reader).await.json()["meta"]["total"], 1);
    let v3 = rev(&app, &reader).await;
    app.post(format!("{base}/{id}/restore?revision={v3}")).acting_as(&editor).await.assert_ok();
    let v4 = rev(&app, &reader).await;
    app.delete(format!("{base}/{id}?revision={v4}")).acting_as(&editor).await.assert_ok();
    let v5 = rev(&app, &reader).await;
    app.delete(format!("{base}/{id}/purge?revision={v5}")).acting_as(&editor).await.assert_forbidden();

    // bulk: gated per operation, atomic, revisions required
    let mut items = Vec::new();
    for n in ["b1", "b2"] {
        let c = app.post(base).json(json!({"values": {"name": n}, "requestId": rid()})).acting_as(&editor).await;
        let i = c.json()["data"]["id"].as_str().unwrap().to_owned();
        items.push(json!({"id": i, "revision": c.json()["data"]["revision"]}));
    }
    let bulk = |op: &str, items: &serde_json::Value| json!({"operation": op, "items": items});
    app.post(format!("{base}/bulk")).json(bulk("trash", &json!(items))).acting_as(&reader).await.assert_forbidden();
    let mut stale = items.clone();
    stale[1]["revision"] = json!("0".repeat(64));
    app.post(format!("{base}/bulk")).json(bulk("trash", &json!(stale))).acting_as(&editor).await.assert_status(409);
    app.post(format!("{base}/bulk")).json(bulk("trash", &json!([]))).acting_as(&editor).await.assert_status(422);
    app.post(format!("{base}/bulk")).json(bulk("nuke", &json!(items))).acting_as(&editor).await.assert_status(422);
    let ok = app.post(format!("{base}/bulk")).json(bulk("trash", &json!(items))).acting_as(&editor).await;
    ok.assert_ok();
    assert_eq!(ok.json()["affected"], 2);
    assert_eq!(app.get(format!("{base}?trashed=true&q=b")).acting_as(&reader).await.json()["meta"]["total"], 3); // b1, b2 and the earlier "Beta"
    // editors may not purge, in bulk either
    app.post(format!("{base}/bulk")).json(bulk("purge", &json!(items))).acting_as(&editor).await.assert_forbidden();
}

#[tokio::test]
async fn record_guard_vetoes_single_records_and_bulk_items() {
    let mut registry = AdminRegistry::new();
    registry.register(Resource::new("categories", "categories", "Categories").uuid().timestamps().trash().field(Field::new("name", Kind::Text).required())).unwrap();
    let reg = registry.clone();
    let app = common::configure()
        .with_auth(|auth, _| { auth.session::<laravel::model::Users<TestUser>>(); })
        .with_services(move |app| {
            app.instance(registry.clone());
            app.instance(RevisionKey::new("test-key"));
            app.instance(ResourceAuthorizer::<TestUser>::allow_all());
            // a locked record cannot be changed or removed; nothing may be renamed to "Locked"
            app.instance(saola_admin::resource::RecordGuard::<TestUser>::new(|_, _, _op, record, values| async move {
                let renamed = values.and_then(|v| v.get("name").cloned()) == Some(json!("Locked"));
                Ok(record["name"] != "Locked" && !renamed)
            }));
        })
        .with_routing(move |routing, _| {
            let reg = reg.clone();
            routing.web(move |route| { route.prefix("/admin").group(|r| mount_routes::<TestUser>(r, &reg)); });
        })
        .create();
    let user = app.scope(async || {
        db::transaction(async |tx| {
            create_resource_events_table(tx).await?;
            tx.schema().create("users", |t| { t.id(); t.string("name"); t.string("email").unique(); t.string("password"); t.remember_token(); t.timestamps(); }).await?;
            tx.schema().create("categories", |t| { t.uuid("id").primary(); t.string("name"); t.timestamps(); t.timestamp("deleted_at").nullable(); }).await
        }).await?;
        create!(TestUser { name: "E", email: "e@x.io", password: "pw" }).await
    }).await.unwrap();

    let base = "/admin/categories/_api";
    let make = async |name: &str| {
        let r = app.post(base).json(json!({"values": {"name": name}, "requestId": laravel::str::uuid().to_string()})).acting_as(&user).await;
        r.assert_status(201);
        (r.json()["data"]["id"].as_str().unwrap().to_owned(), r.json()["data"]["revision"].as_str().unwrap().to_owned())
    };
    let (open, rev) = make("Open").await;
    let (locked, lrev) = make("Locked").await;
    app.put(format!("{base}/{open}")).acting_as(&user).json(json!({"values": {"name": "Locked"}, "revision": rev})).await.assert_forbidden();
    app.put(format!("{base}/{locked}")).acting_as(&user).json(json!({"values": {"name": "Free"}, "revision": lrev})).await.assert_forbidden();
    app.delete(format!("{base}/{locked}?revision={lrev}")).acting_as(&user).await.assert_forbidden();
    app.post(format!("{base}/bulk")).acting_as(&user)
        .json(json!({"operation": "trash", "items": [{"id": open, "revision": rev}, {"id": locked, "revision": lrev}]})).await.assert_forbidden();
    // the veto is all-or-nothing: the open record was not touched
    app.delete(format!("{base}/{open}?revision={rev}")).acting_as(&user).await.assert_ok();
}
