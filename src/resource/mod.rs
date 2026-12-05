//! Lean admin registry: declare a resource once, get menu, route table, and a dynamic-SQL store.
//! Skipped vs PHP: audit sequence, HMAC revision, bulk ops, per-field abilities.
mod audit;
mod store;

use std::collections::BTreeMap;

pub mod http;
pub use http::{Op, RecordGuard, ResourceAuthorizer, mount_routes};
pub use audit::{Actor, RevisionKey, create_resource_events_table};
pub use store::{Created, Transition, DynRow, ListQuery, ResourceStore};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind { Text, Int, Bool, Json }

/// Validation beyond the type check. `Max`/`Min` bound the character count of text or the value of an integer.
#[derive(Debug, Clone, PartialEq)]
pub enum Rule { Max(i64), Min(i64), Regex(String), Unique }

#[derive(Debug, Clone)]
pub struct Field {
    pub rules: Vec<Rule>,
    pub name: String,
    pub kind: Kind,
    pub required: bool,
    /// Shown in the list; always readable.
    pub listed: bool,
    pub searchable: bool,
    pub sortable: bool,
    /// Accepted by create/update.
    pub writable: bool,
}

impl Field {
    pub fn new(name: &str, kind: Kind) -> Self {
        Self { rules: Vec::new(), name: name.into(), kind, required: false, listed: true, searchable: false, sortable: false, writable: true }
    }
    pub fn rule(mut self, r: Rule) -> Self { self.rules.push(r); self }
    pub fn max(self, n: i64) -> Self { self.rule(Rule::Max(n)) }
    pub fn min(self, n: i64) -> Self { self.rule(Rule::Min(n)) }
    pub fn regex(self, p: &str) -> Self { self.rule(Rule::Regex(p.into())) }
    pub fn unique(self) -> Self { self.rule(Rule::Unique) }
    pub fn required(mut self) -> Self { self.required = true; self }
    pub fn searchable(mut self) -> Self { self.searchable = true; self }
    pub fn sortable(mut self) -> Self { self.sortable = true; self }
    pub fn hidden(mut self) -> Self { self.listed = false; self }
    pub fn readonly(mut self) -> Self { self.writable = false; self }
}

#[derive(Debug, Clone)]
pub struct Resource {
    pub name: String,
    pub table: String,
    pub label: String,
    pub module: String,
    pub fields: Vec<Field>,
    pub per_page: u64,
    /// Adds `deleted_at`: delete is soft, restore/purge become available.
    pub trash: bool,
    /// Primary key is a UUID string generated on create (PHP `HasUuids`); otherwise integer.
    pub uuid: bool,
    /// Maintain `created_at` / `updated_at`.
    pub timestamps: bool,
    pub default_sort: (String, bool),
    /// Rules across fields, run on create and update with the record as it would be after the write (stored values + input).
    /// Returns `(field, message)` per failure.
    pub validate: Option<fn(&serde_json::Map<String, serde_json::Value>) -> Vec<(String, String)>>,
}

impl Resource {
    pub fn new(name: &str, table: &str, label: &str) -> Self {
        Self {
            name: name.into(), table: table.into(), label: label.into(), module: String::new(),
            fields: Vec::new(), per_page: 20, trash: false, uuid: true, timestamps: false, default_sort: ("id".into(), false), validate: None,
        }
    }
    pub fn module(mut self, m: &str) -> Self { self.module = m.into(); self }
    pub fn field(mut self, f: Field) -> Self { self.fields.push(f); self }
    pub fn trash(mut self) -> Self { self.trash = true; self }
    /// Ids are UUIDs by default; kept for callers that spell it out.
    pub fn uuid(mut self) -> Self { self.uuid = true; self }
    /// Opt out for a legacy table with integer ids.
    pub fn int_id(mut self) -> Self { self.uuid = false; self }
    pub fn timestamps(mut self) -> Self { self.timestamps = true; self }
    pub fn per_page(mut self, n: u64) -> Self { self.per_page = n.clamp(1, 200); self }
    pub fn validate(mut self, f: fn(&serde_json::Map<String, serde_json::Value>) -> Vec<(String, String)>) -> Self { self.validate = Some(f); self }
    pub fn sort_by(mut self, col: &str, asc: bool) -> Self { self.default_sort = (col.into(), asc); self }
    pub fn get(&self, name: &str) -> Option<&Field> { self.fields.iter().find(|f| f.name == name) }
}

#[derive(Debug, thiserror::Error)]
pub enum AdminError {
    #[error("Resource already registered: {0}")]
    Duplicate(String),
    #[error("Unknown resource: {0}")]
    Unknown(String),
    #[error("Invalid field: {0}")]
    InvalidField(String),
    #[error("Invalid rule pattern for {0}")]
    InvalidRule(String),
    #[error("Validation failed")]
    Validation(Vec<(String, String)>),
    #[error("Resource conflict")]
    Conflict,
    #[error("Record not found")]
    NotFound,
    #[error("Admin database operation failed: {0}")]
    Database(laravel::Error),
}

impl From<laravel::Error> for AdminError {
    fn from(e: laravel::Error) -> Self { Self::Database(e) }
}

#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
pub struct MenuItem { pub module: String, pub resource: String, pub label: String, pub href: String }

#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
pub struct RouteSpec { pub name: String, pub method: &'static str, pub path: String }

#[derive(Debug, Clone, Default)]
pub struct AdminRegistry { resources: BTreeMap<String, Resource> }

impl AdminRegistry {
    pub fn new() -> Self { Self::default() }

    pub fn register(&mut self, r: Resource) -> Result<&mut Self, AdminError> {
        if self.resources.contains_key(&r.name) { return Err(AdminError::Duplicate(r.name)); }
        for f in &r.fields {
            for rule in &f.rules {
                if let Rule::Regex(p) = rule { regex::Regex::new(p).map_err(|_| AdminError::InvalidRule(f.name.clone()))?; }
            }
        }
        self.resources.insert(r.name.clone(), r);
        Ok(self)
    }

    pub fn get(&self, name: &str) -> Result<&Resource, AdminError> {
        self.resources.get(name).ok_or_else(|| AdminError::Unknown(name.into()))
    }

    pub fn menu(&self) -> Vec<MenuItem> {
        self.resources.values().map(|r| MenuItem {
            module: r.module.clone(), resource: r.name.clone(), label: r.label.clone(),
            href: format!("/{}", r.name),
        }).collect()
    }

    /// Route table in the PHP shape: pages + `_api` (no `{record}` verbs beyond restore/purge).
    pub fn routes(&self) -> Vec<RouteSpec> {
        let mut out = Vec::new();
        for r in self.resources.values() {
            let (n, p) = (&r.name, format!("/{}", r.name));
            let mut add = |name: &str, method, path: String| out.push(RouteSpec { name: format!("admin.{n}.{name}"), method, path });
            add("index", "GET", p.clone());
            add("create", "GET", format!("{p}/create"));
            add("edit", "GET", format!("{p}/{{record}}/edit"));
            add("api.index", "GET", format!("{p}/_api"));
            add("api.store", "POST", format!("{p}/_api"));
            if r.trash { add("api.bulk", "POST", format!("{p}/_api/bulk")); }
            add("api.show", "GET", format!("{p}/_api/{{record}}"));
            add("api.update", "PUT", format!("{p}/_api/{{record}}"));
            add("api.destroy", "DELETE", format!("{p}/_api/{{record}}"));
            if r.trash {
                add("api.restore", "POST", format!("{p}/_api/{{record}}/restore"));
                add("api.purge", "DELETE", format!("{p}/_api/{{record}}/purge"));
            }
        }
        out
    }
}
