mod common;
use laravel::Application;
use laravel::config::database::ConnectionConfig;
use laravel::db;
use saola_admin::resource::{Transition, RevisionKey, Actor, AdminError, create_resource_events_table, AdminRegistry, Field, Kind, ListQuery, Resource, ResourceStore};
use serde_json::{Map, Value, json};

fn rid() -> String { laravel::str::uuid().to_string() }
async fn rev(s: &ResourceStore, r: &Resource, id: &str) -> String { s.find(r, id).await.unwrap()["revision"].as_str().unwrap().to_owned() }
fn obj(v: Value) -> Map<String, Value> { v.as_object().unwrap().clone() }

#[tokio::test]
async fn registry_declares_menu_routes_and_store_runs_crud() {
    let categories = Resource::new("categories", "categories", "Danh mục").int_id().module("catalog").trash().per_page(2)
        .field(Field::new("name", Kind::Text).required().searchable().sortable())
        .field(Field::new("active", Kind::Bool))
        .field(Field::new("secret", Kind::Text).hidden().readonly());
    let mut reg = AdminRegistry::new();
    reg.register(categories.clone()).unwrap();
    assert!(matches!(reg.register(categories.clone()), Err(AdminError::Duplicate(_))));
    assert_eq!(reg.menu()[0].href, "/categories");
    let names: Vec<_> = reg.routes().into_iter().map(|r| r.name).collect();
    assert!(names.contains(&"admin.categories.api.restore".to_string()));
    assert_eq!(names.len(), 11);

    let app = common::configure()
        .with_services(|app| { app.instance(RevisionKey::new("test-key")); })
        .create();

    app.scope(async || {
        db::transaction(async |tx| { create_resource_events_table(tx).await?; tx.schema().create("categories", |t| {
            t.id();
            t.string("name");
            t.boolean("active");
            t.string("secret").nullable();
            t.timestamp("deleted_at").nullable();
        }).await }).await.unwrap();

        let s = ResourceStore;
        let a = Actor::new("test", 1);
        let r = reg.get("categories").unwrap();
        for n in ["alpha", "beta", "gamma"] {
            s.create(r, &obj(json!({"name": n, "active": true})), &a, &rid()).await.unwrap();
        }
        // hidden/readonly + missing required + wrong type are rejected
        assert!(s.create(r, &obj(json!({"name": "x", "secret": "s"})), &a, &rid()).await.is_err());
        assert!(s.create(r, &obj(json!({"active": true})), &a, &rid()).await.is_err());
        assert!(s.create(r, &obj(json!({"name": 5})), &a, &rid()).await.is_err());

        let (rows, total) = s.list(r, &ListQuery { page: 1, ..Default::default() }).await.unwrap();
        assert_eq!((rows.len(), total), (2, 3));
        assert_eq!(rows[0]["name"], "gamma"); // default sort id desc
        assert_eq!(rows[0]["active"], true);
        assert!(rows[0].get("secret").is_none());

        let q = ListQuery { search: Some("bet".into()), page: 1, ..Default::default() };
        assert_eq!(s.list(r, &q).await.unwrap().1, 1);
        // unsorted-by-declaration column falls back to the default instead of reaching SQL
        let q = ListQuery { sort: Some("id; DROP TABLE categories".into()), page: 1, ..Default::default() };
        assert_eq!(s.list(r, &q).await.unwrap().1, 3);

        s.update(r, "1", &rev(&s, r, "1").await, &obj(json!({"name": "ALPHA", "active": false})), &a).await.unwrap();
        assert_eq!(s.find(r, "1").await.unwrap()["active"], false);

        s.delete(r, "1", &rev(&s, r, "1").await, &a).await.unwrap();
        assert_eq!(s.list(r, &ListQuery { page: 1, ..Default::default() }).await.unwrap().1, 2);
        let trashed = ListQuery { trashed: true, page: 1, ..Default::default() };
        assert_eq!(s.list(r, &trashed).await.unwrap().1, 1);
        s.restore(r, "1", &rev(&s, r, "1").await, &a).await.unwrap();
        assert_eq!(s.list(r, &trashed).await.unwrap().1, 0);
        s.delete(r, "1", &rev(&s, r, "1").await, &a).await.unwrap();
        s.purge(r, "1", &rev(&s, r, "1").await, &a).await.unwrap();
        assert!(matches!(s.find(r, "1").await, Err(AdminError::NotFound)));
    }).await;
}

#[tokio::test]
async fn rules_collect_errors_and_unique_ignores_the_record_itself() {
    let r = Resource::new("tags", "tags", "Tags").int_id()
        .field(Field::new("name", Kind::Text).required().max(5))
        .field(Field::new("slug", Kind::Text).regex("^[a-z0-9]+(?:-[a-z0-9]+)*$").unique())
        .field(Field::new("rank", Kind::Int).min(0).max(9));
    assert!(AdminRegistry::new().register(Resource::new("x", "x", "x").field(Field::new("f", Kind::Text).regex("("))).is_err());

    let app = common::configure()
        .with_services(|app| { app.instance(RevisionKey::new("test-key")); })
        .create();
    app.scope(async || {
        db::transaction(async |tx| { create_resource_events_table(tx).await?; tx.schema().create("tags", |t| {
            t.id(); t.string("name"); t.string("slug").nullable(); t.integer("rank").nullable();
        }).await }).await.unwrap();
        let s = ResourceStore;
        let a = Actor::new("test", 1);
        let errs = |e: AdminError| match e { AdminError::Validation(v) => v.into_iter().map(|(f, _)| f).collect::<Vec<_>>(), _ => vec![] };

        let bad = s.create(&r, &obj(json!({"name": "toolong", "slug": "Bad Slug", "rank": 10})), &a, &rid()).await.unwrap_err();
        assert_eq!(errs(bad), ["name", "slug", "rank"]);
        assert_eq!(errs(s.create(&r, &obj(json!({"name": ""})), &a, &rid()).await.unwrap_err()), ["name"]);

        let id = s.create(&r, &obj(json!({"name": "a", "slug": "alpha", "rank": 3})), &a, &rid()).await.unwrap().id;
        assert_eq!(errs(s.create(&r, &obj(json!({"name": "b", "slug": "alpha"})), &a, &rid()).await.unwrap_err()), ["slug"]);
        // same record keeps its own slug; empty optional string becomes NULL
        s.update(&r, &id, &rev(&s, &r, &id).await, &obj(json!({"slug": "alpha", "rank": ""})), &a).await.unwrap();
        assert_eq!(s.find(&r, &id).await.unwrap()["rank"], Value::Null);
    }).await;
}

#[tokio::test]
async fn an_optional_field_left_empty_on_a_not_null_column_is_an_error_on_that_field() {
    let r = Resource::new("plans", "plans", "Plans").int_id()
        .field(Field::new("name", Kind::Text).required())
        .field(Field::new("price", Kind::Int).min(0))
        .field(Field::new("unit", Kind::Text))
        .field(Field::new("shown", Kind::Bool))
        .field(Field::new("note", Kind::Text));
    let app = common::configure()
        .with_services(|app| { app.instance(RevisionKey::new("test-key")); })
        .create();
    app.scope(async || {
        db::transaction(async |tx| { create_resource_events_table(tx).await?; tx.schema().create("plans", |t| {
            t.id(); t.string("name"); t.big_integer("price").default(0); t.string("unit").default("month"); t.boolean("shown").default(true); t.string("note").nullable();
        }).await }).await.unwrap();
        let (s, a) = (ResourceStore, Actor::new("test", 1));
        let errs = |e: AdminError| match e { AdminError::Validation(v) => v, e => panic!("{e}") };
        let required = |f: &str| (f.to_owned(), "Required.".to_owned());

        // left out on create: the column default applies
        let id = s.create(&r, &obj(json!({"name": "a"})), &a, &rid()).await.unwrap().id;
        let before = s.find(&r, &id).await.unwrap();
        assert_eq!((&before["price"], &before["unit"], &before["shown"]), (&json!(0), &json!("month"), &json!(true)));

        // every empty field is reported at once, with the other failures, and nothing is written
        let blank = obj(json!({"name": "", "price": "", "unit": "", "shown": null, "note": ""}));
        let all = [required("name"), required("price"), required("unit"), required("shown")];
        assert_eq!(errs(s.update(&r, &id, &rev(&s, &r, &id).await, &blank, &a).await.unwrap_err()), all);
        assert_eq!(errs(s.create(&r, &blank, &a, &rid()).await.unwrap_err()), all);
        assert_eq!(s.find(&r, &id).await.unwrap(), before);

        // a nullable column still takes an empty value, and 0 is a value
        s.update(&r, &id, &rev(&s, &r, &id).await, &obj(json!({"price": 0, "note": ""})), &a).await.unwrap();
        assert_eq!(s.find(&r, &id).await.unwrap()["note"], Value::Null);
    }).await;
}

#[tokio::test]
async fn revisions_guard_writes_and_every_mutation_is_audited_and_create_is_idempotent() {
    let r = Resource::new("notes", "notes", "Notes").int_id().trash()
        .field(Field::new("title", Kind::Text).required().unique());
    let app = common::configure()
        .with_services(|app| { app.instance(RevisionKey::new("test-key")); })
        .create();
    app.scope(async || {
        db::transaction(async |tx| { create_resource_events_table(tx).await?; tx.schema().create("notes", |t| {
            t.id(); t.string("title"); t.timestamp("deleted_at").nullable();
        }).await }).await.unwrap();
        let (s, a) = (ResourceStore, Actor::new("test", 1));
        let req = rid();
        let first = s.create(&r, &obj(json!({"title": "one"})), &a, &req).await.unwrap();
        assert!(!first.replayed);
        // same request id + same input replays (even though `title` is now taken); other input conflicts
        let again = s.create(&r, &obj(json!({"title": "one"})), &a, &req).await.unwrap();
        assert_eq!((again.id.clone(), again.replayed), (first.id.clone(), true));
        assert!(matches!(s.create(&r, &obj(json!({"title": "two"})), &a, &req).await, Err(AdminError::Conflict)));
        // another actor may reuse the id
        assert!(!s.create(&r, &obj(json!({"title": "three"})), &Actor::new("test", 2), &req).await.unwrap().replayed);

        let id = first.id;
        let v1 = rev(&s, &r, &id).await;
        assert_eq!(v1, rev(&s, &r, &id).await); // stable until something changes
        s.update(&r, &id, &v1, &obj(json!({"title": "uno"})), &a).await.unwrap();
        let v2 = rev(&s, &r, &id).await;
        assert_ne!(v1, v2);
        // stale revision: 409 and nothing written
        assert!(matches!(s.update(&r, &id, &v1, &obj(json!({"title": "stale"})), &a).await, Err(AdminError::Conflict)));
        assert_eq!(s.find(&r, &id).await.unwrap()["title"], "uno");
        assert!(matches!(s.delete(&r, &id, &v1, &a).await, Err(AdminError::Conflict)));

        s.delete(&r, &id, &v2, &a).await.unwrap();
        // a trashed record cannot be edited or trashed twice
        let v3 = rev(&s, &r, &id).await;
        assert!(matches!(s.update(&r, &id, &v3, &obj(json!({"title": "x"})), &a).await, Err(AdminError::Conflict)));
        s.restore(&r, &id, &v3, &a).await.unwrap();

        // bulk: all-or-nothing, atomic across revision/state checks
        let mut ids = vec![id.clone()];
        for t in ["bulk-a", "bulk-b"] { ids.push(s.create(&r, &obj(json!({"title": t})), &a, &rid()).await.unwrap().id); }
        let mut items = Vec::new();
        for i in &ids { items.push((i.clone(), rev(&s, &r, i).await)); }
        let mut stale = items.clone();
        stale[1].1 = "0".repeat(64);
        assert!(matches!(s.transition(&r, Transition::Trash, &stale, &a).await, Err(AdminError::Conflict)));
        assert!(matches!(s.transition(&r, Transition::Restore, &items, &a).await, Err(AdminError::Conflict))); // not trashed
        assert!(matches!(s.transition(&r, Transition::Trash, &[], &a).await, Err(AdminError::InvalidField(_))));
        assert!(matches!(s.transition(&r, Transition::Trash, &[items[0].clone(), items[0].clone()], &a).await, Err(AdminError::InvalidField(_))));
        assert_eq!(s.find(&r, &ids[0]).await.unwrap()["deleted_at"], Value::Null); // nothing was written
        assert_eq!(s.transition(&r, Transition::Trash, &items, &a).await.unwrap(), 3);
        let mut trashed = Vec::new();
        for i in &ids { trashed.push((i.clone(), rev(&s, &r, i).await)); }
        assert_eq!(s.transition(&r, Transition::Purge, &trashed, &a).await.unwrap(), 3);
        assert!(matches!(s.find(&r, &ids[1]).await, Err(AdminError::NotFound)));

        let ops: Vec<String> = db::table("saola_resource_events").filter(laravel::db::col("record_key").eq(id.as_str()))
            .order_by("sequence").pluck::<String>("operation").await.unwrap();
        assert_eq!(ops, ["create", "update", "trash", "restore", "trash", "purge"]);
    }).await;
}
