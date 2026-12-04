//! JSON `_api` endpoints for registered resources (pages need views and come later).
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use laravel::auth::Authenticatable;
use laravel::http::{IntoResponse, Json, Query, Request, Response, StatusCode};
use laravel::routing::{Params, Router};
use laravel::validation::InvalidInput;
use serde_json::{Map, Value, json};

use super::{Actor, Transition, AdminError, AdminRegistry, ListQuery, Resource, ResourceStore};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op { Read, Create, Update, Delete, Restore, Purge }

type Check<U> = Arc<dyn Fn(&U, &str, Op) -> Pin<Box<dyn Future<Output = laravel::Result<bool>> + Send>> + Send + Sync>;

/// Per-resource/operation gate. Without one registered in the container every call is denied.
pub struct ResourceAuthorizer<U: 'static>(Check<U>);

impl<U: 'static> Clone for ResourceAuthorizer<U> {
    fn clone(&self) -> Self { Self(Arc::clone(&self.0)) }
}

impl<U: 'static> ResourceAuthorizer<U> {
    pub fn new<F, Fut>(check: F) -> Self
    where F: Fn(&U, &str, Op) -> Fut + Send + Sync + 'static, Fut: Future<Output = laravel::Result<bool>> + Send + 'static {
        Self(Arc::new(move |u, r, op| Box::pin(check(u, r, op))))
    }
    pub fn deny_all() -> Self { Self::new(|_, _, _| async { Ok(false) }) }
    pub fn allow_all() -> Self { Self::new(|_, _, _| async { Ok(true) }) }
}

type RecordFn<U> = Arc<dyn Fn(&U, &str, Op, Value, Option<Map<String, Value>>) -> Pin<Box<dyn Future<Output = laravel::Result<bool>> + Send>> + Send + Sync>;

/// Per-record rule, asked after the resource-level [`ResourceAuthorizer`] for update/delete/restore/purge (and every bulk item):
/// `(actor, resource, operation, current record, incoming values on update)`. Without one registered every record is allowed.
/// Example: staff may edit plain accounts, never an owner or a peer with roles, and never change an account's type.
pub struct RecordGuard<U: 'static>(RecordFn<U>);

impl<U: 'static> Clone for RecordGuard<U> {
    fn clone(&self) -> Self { Self(Arc::clone(&self.0)) }
}

impl<U: 'static> RecordGuard<U> {
    pub fn new<F, Fut>(check: F) -> Self
    where F: Fn(&U, &str, Op, Value, Option<Map<String, Value>>) -> Fut + Send + Sync + 'static, Fut: Future<Output = laravel::Result<bool>> + Send + 'static {
        Self(Arc::new(move |u, r, op, rec, vals| Box::pin(check(u, r, op, rec, vals))))
    }
}

fn op_of(t: Transition) -> Op {
    match t { Transition::Trash => Op::Delete, Transition::Restore => Op::Restore, Transition::Purge => Op::Purge }
}

async fn guard<U: Authenticatable>(user: &U, name: &str, op: Op, res: &Resource, id: &str, values: Option<&Map<String, Value>>) -> laravel::Result<()> {
    let Ok(g) = laravel::resolve::<RecordGuard<U>>().await else { return Ok(()) };
    let record = ResourceStore.find(res, id).await.map_err(map)?;
    if (g.0)(user, name, op, record, values.cloned()).await? { Ok(()) } else { Err(laravel::abort_with(403, "This action is unauthorized.")) }
}

#[laravel::query]
pub struct ListParams {
    #[default]
    q: String,
    #[default]
    sort: String,
    #[default]
    desc: bool,
    #[default]
    trashed: bool,
    #[default = 1]
    page: u32,
}

#[laravel::query]
pub struct RevisionParam {
    #[default]
    revision: String,
}

/// Mounts `{name}/_api` routes for every resource in `registry` (route names in `AdminRegistry::routes`).
///
/// Writes follow the PHP contract: create takes `{values, requestId}` (idempotent), update takes `{values, revision}`,
/// delete/restore/purge take `?revision=`. A stale revision is a 409.
pub fn mount_routes<U: Authenticatable>(router: &mut Router, registry: &AdminRegistry) {
    for r in registry.routes().iter().map(|s| s.path.split('/').nth(1).unwrap_or_default().to_owned()).collect::<std::collections::BTreeSet<_>>() {
        let base = format!("/{r}/_api");
        let n = r.clone();
        router.get(&base, async move |Query(p): Query<ListParams>, req: Request| {
            let (res, _, _) = gate::<U>(&req, &n, Op::Read).await?;
            let q = ListQuery { search: Some(p.q).filter(|s| !s.is_empty()), sort: Some(p.sort).filter(|s| !s.is_empty()), desc: p.desc, page: p.page.into(), trashed: p.trashed };
            let (rows, total) = ResourceStore.list(&res, &q).await.map_err(map)?;
            Ok::<_, laravel::Error>(private(json!({"data": rows, "meta": {"total": total, "perPage": res.per_page, "page": q.page}}), StatusCode::OK))
        });
        let n = r.clone();
        router.post(&base, async move |req: Request| {
            let (res, actor, _) = gate::<U>(&req, &n, Op::Create).await?;
            let mut b = body(&req)?;
            let values = take_values(&mut b)?;
            let request_id = take_str(&mut b, "requestId")?;
            if !b.is_empty() { return Err(InvalidInput::new().with("body", "Unexpected keys.").into()); }
            let made = ResourceStore.create(&res, &values, &actor, &request_id).await.map_err(map)?;
            let status = if made.replayed { StatusCode::OK } else { StatusCode::CREATED };
            Ok::<_, laravel::Error>(private(json!({"data": ResourceStore.find(&res, &made.id).await.map_err(map)?, "replayed": made.replayed}), status))
        });
        let n = r.clone();
        router.post(&format!("{base}/bulk"), async move |req: Request| {
            let mut b = body(&req)?;
            let op = match take_str(&mut b, "operation")?.as_str() {
                "trash" => Transition::Trash,
                "restore" => Transition::Restore,
                "purge" => Transition::Purge,
                _ => return Err(InvalidInput::new().with("operation", "Unknown operation.").into()),
            };
            let (res, actor, user) = gate::<U>(&req, &n, match op { Transition::Trash => Op::Delete, Transition::Restore => Op::Restore, Transition::Purge => Op::Purge }).await?;
            let items = match b.remove("items") {
                Some(Value::Array(list)) => list.into_iter().map(|v| match (v.get("id").and_then(Value::as_str), v.get("revision").and_then(Value::as_str)) {
                    (Some(id), Some(rev)) => Ok((id.to_owned(), rev.to_owned())),
                    _ => Err(InvalidInput::new().with("items", "Each item needs id and revision.").into()),
                }).collect::<laravel::Result<Vec<_>>>()?,
                _ => return Err(InvalidInput::new().with("items", "Expected a list.").into()),
            };
            if !b.is_empty() { return Err(InvalidInput::new().with("body", "Unexpected keys.").into()); }
            for (id, _) in &items { guard(&user, &n, op_of(op), &res, id, None).await?; }
            let affected = ResourceStore.transition(&res, op, &items, &actor).await.map_err(map)?;
            Ok::<_, laravel::Error>(private(json!({"affected": affected}), StatusCode::OK))
        });
        let one = format!("{base}/{{record}}");
        let n = r.clone();
        router.get(&one, async move |Params(id): Params<String>, req: Request| {
            let (res, _, _) = gate::<U>(&req, &n, Op::Read).await?;
            Ok::<_, laravel::Error>(private(json!({"data": ResourceStore.find(&res, &id).await.map_err(map)?}), StatusCode::OK))
        });
        let n = r.clone();
        router.put(&one, async move |Params(id): Params<String>, req: Request| {
            let (res, actor, user) = gate::<U>(&req, &n, Op::Update).await?;
            let mut b = body(&req)?;
            let values = take_values(&mut b)?;
            let revision = take_str(&mut b, "revision")?;
            if !b.is_empty() { return Err(InvalidInput::new().with("body", "Unexpected keys.").into()); }
            guard(&user, &n, Op::Update, &res, &id, Some(&values)).await?;
            ResourceStore.update(&res, &id, &revision, &values, &actor).await.map_err(map)?;
            Ok::<_, laravel::Error>(private(json!({"data": ResourceStore.find(&res, &id).await.map_err(map)?}), StatusCode::OK))
        });
        let n = r.clone();
        router.delete(&one, async move |Params(id): Params<String>, Query(p): Query<RevisionParam>, req: Request| {
            let (res, actor, user) = gate::<U>(&req, &n, Op::Delete).await?;
            guard(&user, &n, Op::Delete, &res, &id, None).await?;
            ResourceStore.delete(&res, &id, &p.revision, &actor).await.map_err(map)?;
            Ok::<_, laravel::Error>(private(json!({"ok": true}), StatusCode::OK))
        });
        let n = r.clone();
        router.post(&format!("{one}/restore"), async move |Params(id): Params<String>, Query(p): Query<RevisionParam>, req: Request| {
            let (res, actor, user) = gate::<U>(&req, &n, Op::Restore).await?;
            guard(&user, &n, Op::Restore, &res, &id, None).await?;
            ResourceStore.restore(&res, &id, &p.revision, &actor).await.map_err(map)?;
            Ok::<_, laravel::Error>(private(json!({"data": ResourceStore.find(&res, &id).await.map_err(map)?}), StatusCode::OK))
        });
        let n = r.clone();
        router.delete(&format!("{one}/purge"), async move |Params(id): Params<String>, Query(p): Query<RevisionParam>, req: Request| {
            let (res, actor, user) = gate::<U>(&req, &n, Op::Purge).await?;
            guard(&user, &n, Op::Purge, &res, &id, None).await?;
            ResourceStore.purge(&res, &id, &p.revision, &actor).await.map_err(map)?;
            Ok::<_, laravel::Error>(private(json!({"ok": true}), StatusCode::OK))
        });
    }
}

async fn gate<U: Authenticatable>(req: &Request, name: &str, op: Op) -> laravel::Result<(Resource, Actor, U)> {
    let user = req.user::<U>().await?.ok_or_else(|| laravel::abort_with(401, "Unauthenticated."))?;
    let registry = laravel::resolve::<AdminRegistry>().await?;
    let res = registry.get(name).map_err(map)?.clone();
    let auth = laravel::resolve::<ResourceAuthorizer<U>>().await.map(|a| (*a).clone()).unwrap_or_else(|_| ResourceAuthorizer::deny_all());
    if !(auth.0)(&user, name, op).await? {
        return Err(laravel::abort_with(403, "This action is unauthorized."));
    }
    let id = match serde_json::to_value(user.auth_id()) { Ok(Value::String(s)) => s, Ok(v) => v.to_string(), Err(_) => String::new() };
    Ok((res, Actor::new(std::any::type_name::<U>(), id), user))
}

fn take_values(b: &mut Map<String, Value>) -> laravel::Result<Map<String, Value>> {
    match b.remove("values") {
        Some(Value::Object(m)) => Ok(m),
        _ => Err(InvalidInput::new().with("values", "Expected an object.").into()),
    }
}

fn take_str(b: &mut Map<String, Value>, key: &str) -> laravel::Result<String> {
    match b.remove(key) {
        Some(Value::String(s)) if !s.is_empty() => Ok(s),
        _ => Err(InvalidInput::new().with(key, "Required.").into()),
    }
}

fn body(req: &Request) -> laravel::Result<Map<String, Value>> {
    let bytes = req.content().ok_or_else(|| InvalidInput::new().with("body", "Request body is required."))?;
    match serde_json::from_slice(bytes) {
        Ok(Value::Object(m)) => Ok(m),
        _ => Err(InvalidInput::new().with("body", "Expected a JSON object.").into()),
    }
}

fn private(payload: Value, status: StatusCode) -> Response {
    (status, Json(payload)).into_response().with_header("cache-control", "private, no-store")
}

fn map(e: AdminError) -> laravel::Error {
    match e {
        AdminError::Unknown(_) | AdminError::NotFound => laravel::abort(404),
        AdminError::Conflict => laravel::abort_with(409, "Resource conflict."),
        AdminError::Validation(list) => list.into_iter().fold(InvalidInput::new(), |e, (f, m)| e.with(f, m)).into(),
        AdminError::InvalidField(f) => InvalidInput::new().with(f, "Invalid value.").into(),
        AdminError::Database(e) => e,
        other => laravel::Error::msg(other.to_string()),
    }
}
