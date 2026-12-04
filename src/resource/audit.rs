//! Audit trail + optimistic concurrency, same table shape as PHP `saola_resource_events`.
use hmac::{Hmac, Mac};
use sha2::Sha256;
use laravel::db::{self, AnyTransaction, FromRow, col, values};
use serde_json::{Map, Value};

use super::{AdminError, Resource};

pub const TABLE: &str = "saola_resource_events";

/// Who did it (PHP `actor_type` / `actor_key`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor { pub kind: String, pub key: String }

impl Actor {
    pub fn new(kind: &str, key: impl ToString) -> Self { Self { kind: kind.into(), key: key.to_string() } }
}

pub async fn create_resource_events_table(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema().create(TABLE, |t| {
        t.big_increments("sequence");
        t.uuid("id").unique();
        t.string("resource").length(64);
        t.string("record_key").length(191).nullable();
        t.string("actor_type").length(191);
        t.string("actor_key").length(191);
        t.string("operation").length(16);
        t.text("changed_keys");
        t.uuid("request_id").nullable();
        t.string("input_hash").length(64).nullable();
        t.timestamp("created_at");
        t.unique(["actor_type", "actor_key", "resource", "request_id"]);
        t.index(["resource", "record_key"]);
    }).await
}

fn sign(key: &[u8], message: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(message.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// Secret for revision tokens and request hashes (the app key). Without one, writes fail closed.
#[derive(Debug, Clone)]
pub struct RevisionKey(Vec<u8>);

impl RevisionKey {
    pub fn new(key: impl AsRef<[u8]>) -> Self { Self(key.as_ref().to_vec()) }
}

async fn secret() -> laravel::Result<Vec<u8>> {
    let key = laravel::resolve::<RevisionKey>().await
        .map_err(|_| laravel::Error::msg("saola-admin: register a RevisionKey (see ResourceServiceProvider)"))?;
    if key.0.is_empty() { return Err(laravel::Error::msg("saola-admin: empty revision key (set APP_KEY)")); }
    Ok(key.0.clone())
}

/// HMAC of the input, for idempotent create replays.
pub async fn input_hash(input: &Map<String, Value>) -> laravel::Result<String> {
    Ok(sign(&secret().await?, &serde_json::to_string(input).unwrap_or_default()))
}

/// Opaque version token: changes whenever the row or its audit sequence changes.
pub fn revision(key: &[u8], r: &Resource, id: &str, sequence: i64, row: &Map<String, Value>) -> String {
    sign(key, &serde_json::to_string(&(&r.name, &r.table, id, sequence, row)).unwrap_or_default())
}

pub async fn revision_of(r: &Resource, id: &str, row: &Map<String, Value>) -> Result<String, AdminError> {
    let seq = db::table(TABLE).filter(col("resource").eq(r.name.as_str()) & col("record_key").eq(id)).max::<i64>("sequence").await?.unwrap_or(0);
    Ok(revision(&secret().await?, r, id, seq, row))
}

/// Revisions for a page of rows with one audit query.
pub async fn revisions(r: &Resource, rows: &[(String, Map<String, Value>)]) -> Result<Vec<String>, AdminError> {
    let ids: Vec<&str> = rows.iter().map(|(id, _)| id.as_str()).collect();
    // ponytail: pulls every event of the page's records; switch to GROUP BY MAX if histories grow long.
    let events = db::table(TABLE).select(["record_key", "sequence"])
        .filter(col("resource").eq(r.name.as_str()) & col("record_key").is_in(ids)).get::<(String, i64)>().await?;
    let key = secret().await?;
    Ok(rows.iter().map(|(id, row)| {
        let seq = events.iter().filter(|(k, _)| k == id).map(|(_, s)| *s).max().unwrap_or(0);
        revision(&key, r, id, seq, row)
    }).collect())
}

pub async fn record(r: &Resource, actor: &Actor, op: &str, id: &str, keys: &[String], request: Option<(laravel::str::Uuid, &str)>) -> Result<(), AdminError> {
    let changed = serde_json::to_string(keys).unwrap_or_default();
    db::table(TABLE).insert(values! {
        id: laravel::str::uuid(), resource: r.name.as_str(), record_key: id,
        actor_type: actor.kind.as_str(), actor_key: actor.key.as_str(), operation: op, changed_keys: changed,
        request_id: request.map(|(r, _)| r), input_hash: request.map(|(_, h)| h.to_owned()), created_at: laravel::now(),
    }).await?;
    Ok(())
}

#[derive(Debug, FromRow)]
struct Receipt { record_key: Option<String>, input_hash: Option<String> }

/// A prior create by this actor with the same request id: `(record id, input hash)`.
pub async fn receipt(r: &Resource, actor: &Actor, request_id: laravel::str::Uuid) -> Result<Option<(String, String)>, AdminError> {
    let row = db::table(TABLE).filter(
        col("actor_type").eq(actor.kind.as_str()) & col("actor_key").eq(actor.key.as_str())
            & col("resource").eq(r.name.as_str()) & col("request_id").eq(request_id),
    ).first::<Receipt>().await?;
    Ok(row.and_then(|r| Some((r.record_key?, r.input_hash?))))
}
