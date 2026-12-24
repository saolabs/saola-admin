use laravel::db::{self, Row, Condition, FromRow, col, values};
use laravel::db::Values;
use serde_json::{Map, Value};

use super::audit::{self, Actor};
use super::{AdminError, Kind, Resource, Rule};

/// A row decoded without a static type: every column becomes a JSON value.
#[derive(Debug, Clone)]
pub struct DynRow(pub Map<String, Value>);

impl FromRow for DynRow {
    fn from_row(row: &Row) -> laravel::Result<Self> {
        let mut map = Map::new();
        for name in row.column_names() {
            let v = if let Ok(v) = row.try_get::<Option<i64>>(name) { v.map_or(Value::Null, Value::from) }
            else if let Ok(v) = row.try_get::<Option<f64>>(name) { v.map_or(Value::Null, Value::from) }
            else if let Ok(v) = row.try_get::<Option<bool>>(name) { v.map_or(Value::Null, Value::from) }
            else if let Ok(v) = row.try_get::<Option<laravel::str::Uuid>>(name) { v.map_or(Value::Null, |u| Value::from(u.to_string())) }
            else if let Ok(v) = row.try_get::<Option<laravel::time::Timestamp>>(name) { v.map_or(Value::Null, |t| Value::from(t.to_string())) }
            else if let Ok(v) = row.try_get::<Option<String>>(name) { v.map_or(Value::Null, Value::from) }
            // PostgreSQL `json`/`jsonb` refuses a text read; tried last so SQLite text that happens to parse stays text.
            else { row.try_get::<Option<Value>>(name)?.unwrap_or(Value::Null) };
            map.insert(name.to_owned(), v);
        }
        Ok(Self(map))
    }
}

/// A bulk state change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transition { Trash, Restore, Purge }

impl Transition {
    pub fn as_str(self) -> &'static str {
        match self { Self::Trash => "trash", Self::Restore => "restore", Self::Purge => "purge" }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Created { pub id: String, pub replayed: bool }

fn id_of(row: &Map<String, Value>) -> String {
    match row.get("id") { Some(Value::String(s)) => s.clone(), Some(v) => v.to_string(), None => String::new() }
}

#[derive(Debug, Default, Clone)]
pub struct ListQuery {
    pub search: Option<String>,
    pub sort: Option<String>,
    pub desc: bool,
    pub page: u64,
    pub trashed: bool,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ResourceStore;

impl ResourceStore {
    pub async fn list(&self, r: &Resource, q: &ListQuery) -> Result<(Vec<Value>, u64), AdminError> {
        let mut b = db::table(r.table.as_str());
        if r.trash {
            b = b.filter(if q.trashed { col("deleted_at").is_not_null() } else { col("deleted_at").is_null() });
        }
        if let Some(s) = q.search.as_deref().filter(|s| !s.is_empty()) {
            let mut cond = None;
            for f in r.fields.iter().filter(|f| f.searchable) {
                let c = col(f.name.as_str()).contains(s);
                cond = Some(match cond { Some(prev) => prev | c, None => c });
            }
            if let Some(c) = cond { b = b.filter(c); }
        }
        // Whitelist: only declared sortable columns (or the default) reach the SQL.
        let (dcol, dasc) = &r.default_sort;
        let (name, desc) = match q.sort.as_deref().and_then(|s| r.get(s)).filter(|f| f.sortable) {
            Some(f) => (f.name.as_str(), q.desc),
            None => (dcol.as_str(), !*dasc),
        };
        b = b.order_by(if desc { col(name).desc() } else { col(name).asc() });
        let page = b.paginate::<DynRow>(r.per_page).page(q.page.max(1)).await?;
        let total = page.total();
        let items = page.into_items();
        let keyed: Vec<_> = items.iter().map(|row| (id_of(&row.0), row.0.clone())).collect();
        let revs = audit::revisions(r, &keyed).await?;
        let rows = items.into_iter().zip(revs).map(|(row, rev)| self.project(r, row, rev)).collect();
        Ok((rows, total))
    }

    /// One record with its `revision` token.
    pub async fn find(&self, r: &Resource, id: &str) -> Result<Value, AdminError> {
        let row = self.row(r, id).await?;
        let rev = audit::revision_of(r, id, &row.0).await?;
        Ok(self.project(r, row, rev))
    }

    async fn row(&self, r: &Resource, id: &str) -> Result<DynRow, AdminError> {
        db::table(r.table.as_str()).filter(self.key(r, id)?).first::<DynRow>().await?.ok_or(AdminError::NotFound)
    }

    /// Runs `f` in a transaction. Only database errors roll back; validation/conflict errors are raised before any write.
    async fn atomic<T, F: AsyncFnOnce() -> Result<T, AdminError>>(&self, f: F) -> Result<T, AdminError> {
        let mut f = Some(f);
        let out = db::transaction(async |_| {
            match (f.take().expect("runs once"))().await {
                Ok(v) => Ok(Ok(v)),
                Err(AdminError::Database(e)) => Err(e),
                Err(e) => Ok(Err(e)),
            }
        }).await?;
        out
    }

    /// Idempotent create: the same `request_id` + input replays the first result; a different input is a conflict.
    pub async fn create(&self, r: &Resource, input: &Map<String, Value>, actor: &Actor, request_id: &str) -> Result<Created, AdminError> {
        let request_id: laravel::str::Uuid = request_id.parse().map_err(|_| AdminError::InvalidField("requestId".into()))?;
        let hash = audit::input_hash(input).await?;
        if let Some((id, prior)) = audit::receipt(r, actor, request_id).await? {
            return if prior == hash { Ok(Created { id, replayed: true }) } else { Err(AdminError::Conflict) };
        }
        let mut vals = self.writable(r, input, true).await?;
        self.check_unique(r, input, None).await?;
        Self::cross(r, input.clone())?;
        if r.timestamps { let now = laravel::now(); vals = vals.set("created_at", now.clone()).set("updated_at", now); }
        self.atomic(async || {
            let id = if r.uuid {
                let id = laravel::str::uuid();
                db::table(r.table.as_str()).insert(vals.set("id", id)).await?;
                id.to_string()
            } else {
                db::table(r.table.as_str()).insert_get_id(vals, "id").await?.to_string()
            };
            let keys: Vec<String> = input.keys().cloned().collect();
            audit::record(r, actor, "create", &id, &keys, Some((request_id, &hash))).await?;
            Ok(Created { id, replayed: false })
        }).await
    }

    pub async fn update(&self, r: &Resource, id: &str, revision: &str, input: &Map<String, Value>, actor: &Actor) -> Result<(), AdminError> {
        let mut vals = self.writable(r, input, false).await?;
        self.check_unique(r, input, Some(id)).await?;
        if r.validate.is_some() {
            let mut merged = self.row(r, id).await?.0;
            merged.extend(input.clone());
            Self::cross(r, merged)?;
        }
        if r.timestamps { vals = vals.set("updated_at", laravel::now()); }
        self.atomic(async || {
            let row = self.current(r, id, revision).await?;
            if r.trash && !row.0.get("deleted_at").is_some_and(Value::is_null) { return Err(AdminError::Conflict); }
            db::table(r.table.as_str()).filter(self.key(r, id)?).update(vals).await?;
            let keys: Vec<String> = input.keys().cloned().collect();
            audit::record(r, actor, "update", id, &keys, None).await?;
            Ok(())
        }).await
    }

    /// Soft delete when the resource has a trash, otherwise a hard delete.
    pub async fn delete(&self, r: &Resource, id: &str, revision: &str, actor: &Actor) -> Result<(), AdminError> {
        self.atomic(async || {
            let row = self.current(r, id, revision).await?;
            let t = db::table(r.table.as_str()).filter(self.key(r, id)?);
            if r.trash {
                if !row.0.get("deleted_at").is_some_and(Value::is_null) { return Err(AdminError::Conflict); }
                t.update(values! { deleted_at: laravel::now() }).await?;
            } else {
                t.delete().await?;
            }
            audit::record(r, actor, if r.trash { "trash" } else { "delete" }, id, &[], None).await?;
            Ok(())
        }).await
    }

    pub async fn restore(&self, r: &Resource, id: &str, revision: &str, actor: &Actor) -> Result<(), AdminError> {
        self.need_trash(r)?;
        self.atomic(async || {
            let row = self.current(r, id, revision).await?;
            if row.0.get("deleted_at").is_some_and(Value::is_null) { return Err(AdminError::Conflict); }
            db::table(r.table.as_str()).filter(self.key(r, id)?)
                .update(values! { deleted_at: Option::<laravel::time::Timestamp>::None }).await?;
            audit::record(r, actor, "restore", id, &[], None).await?;
            Ok(())
        }).await
    }

    pub async fn purge(&self, r: &Resource, id: &str, revision: &str, actor: &Actor) -> Result<(), AdminError> {
        self.need_trash(r)?;
        self.atomic(async || {
            let row = self.current(r, id, revision).await?;
            if row.0.get("deleted_at").is_some_and(Value::is_null) { return Err(AdminError::Conflict); }
            db::table(r.table.as_str()).filter(self.key(r, id)?).delete().await?;
            audit::record(r, actor, "purge", id, &[], None).await?;
            Ok(())
        }).await
    }

    /// Trash / restore / purge up to 50 records atomically: every revision and state is checked before the first write.
    pub async fn transition(&self, r: &Resource, op: Transition, items: &[(String, String)], actor: &Actor) -> Result<usize, AdminError> {
        self.need_trash(r)?;
        let mut items = items.to_vec();
        items.sort();
        let distinct = items.windows(2).all(|w| w[0].0 != w[1].0);
        if items.is_empty() || items.len() > 50 || !distinct
            || items.iter().any(|(id, _)| id.is_empty() || id.len() > 191 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
        {
            return Err(AdminError::InvalidField("items".into()));
        }
        self.atomic(async || {
            for (id, rev) in &items {
                let row = self.current(r, id, rev).await?;
                // trash needs a live record; restore and purge need a trashed one
                let live = row.0.get("deleted_at").is_some_and(Value::is_null);
                if live != (op == Transition::Trash) { return Err(AdminError::Conflict); }
            }
            for (id, _) in &items {
                let t = db::table(r.table.as_str()).filter(self.key(r, id)?);
                match op {
                    Transition::Trash => { t.update(values! { deleted_at: laravel::now() }).await?; }
                    Transition::Restore => { t.update(values! { deleted_at: Option::<laravel::time::Timestamp>::None }).await?; }
                    Transition::Purge => { t.delete().await?; }
                }
                audit::record(r, actor, op.as_str(), id, &[], None).await?;
            }
            Ok(items.len())
        }).await
    }

    /// The row, after proving the caller saw its latest state (409 otherwise).
    async fn current(&self, r: &Resource, id: &str, revision: &str) -> Result<DynRow, AdminError> {
        let row = self.row(r, id).await?;
        if audit::revision_of(r, id, &row.0).await? != revision { return Err(AdminError::Conflict); }
        Ok(row)
    }

    fn key(&self, r: &Resource, id: &str) -> Result<Condition, AdminError> {
        if r.uuid { Ok(col("id").eq(id.parse::<laravel::str::Uuid>().map_err(|_| AdminError::NotFound)?)) } else { Ok(col("id").eq(id.parse::<i64>().map_err(|_| AdminError::NotFound)?)) }
    }

    fn need_trash(&self, r: &Resource) -> Result<(), AdminError> {
        if r.trash { Ok(()) } else { Err(AdminError::InvalidField("trash".into())) }
    }

    /// Only declared listed fields (+ id/deleted_at) leave the server.
    fn project(&self, r: &Resource, row: DynRow, revision: String) -> Value {
        let mut out = Map::new();
        out.insert("revision".into(), Value::String(revision));
        for k in ["id", "deleted_at"] {
            if let Some(v) = row.0.get(k) { out.insert(k.into(), v.clone()); }
        }
        for f in r.fields.iter().filter(|f| f.listed) {
            if let Some(v) = row.0.get(&f.name) {
                let v = match (f.kind, v) {
                    (Kind::Bool, Value::Number(n)) => Value::Bool(n.as_i64() != Some(0)),
                    (Kind::Json, Value::String(s)) => serde_json::from_str(s).unwrap_or(Value::Null),
                    _ => v.clone(),
                };
                out.insert(f.name.clone(), v);
            }
        }
        Value::Object(out)
    }

    /// Optional fields sent empty although their column refuses NULL: rejected here so the form points at the field instead of a 500.
    async fn refuses_null(&self, r: &Resource, input: &Map<String, Value>) -> Result<Vec<String>, AdminError> {
        let empty = |v: &Value| v.is_null() || v.as_str() == Some("");
        if !r.fields.iter().any(|f| f.writable && !f.required && input.get(&f.name).is_some_and(empty)) { return Ok(Vec::new()); }
        let columns = db::transaction(async |tx| tx.schema().columns(r.table.as_str()).await).await?;
        Ok(columns.into_iter().filter(|c| !c.nullable).map(|c| c.name).collect())
    }

    /// Type + rule checks collect every failure so the form can show them all; `Unique` runs after, in `check_unique`.
    async fn writable(&self, r: &Resource, input: &Map<String, Value>, creating: bool) -> Result<Values, AdminError> {
        for k in input.keys() {
            if !r.get(k).is_some_and(|f| f.writable) { return Err(AdminError::InvalidField(k.clone())); }
        }
        let refuses_null = self.refuses_null(r, input).await?;
        let mut errors: Vec<(String, String)> = Vec::new();
        let mut vals = Values::new();
        for f in r.fields.iter().filter(|f| f.writable) {
            let name = f.name.as_str();
            let mut fail = |m: &str| errors.push((f.name.clone(), m.to_owned()));
            let v = match input.get(name) {
                None if creating && f.required => { fail("Required."); continue; }
                None => continue,
                // Browsers send "" for an empty optional input; store it as NULL like Laravel's ConvertEmptyStringsToNull.
                Some(Value::String(s)) if s.is_empty() => &Value::Null,
                Some(v) => v,
            };
            if v.is_null() {
                if f.required || refuses_null.contains(&f.name) { fail("Required."); } else {
                    // NULL must be bound with the column's type: Postgres will not coerce text NULL to int/bool.
                    vals = match f.kind {
                        Kind::Int => vals.set(name, Option::<i64>::None),
                        Kind::Bool => vals.set(name, Option::<bool>::None),
                        _ => vals.set(name, Option::<String>::None),
                    };
                }
                continue;
            }
            match (f.kind, v) {
                (Kind::Text, Value::String(s)) => { rules(f, v, &mut fail); vals = vals.set(name, s.as_str()); }
                (Kind::Int, Value::Number(n)) if n.is_i64() => { rules(f, v, &mut fail); vals = vals.set(name, n.as_i64().unwrap_or_default()); }
                (Kind::Bool, Value::Bool(b)) => vals = vals.set(name, *b),
                (Kind::Json, v) => vals = vals.set(name, v.to_string()),
                _ => fail("Invalid type."),
            }
        }
        if errors.is_empty() { Ok(vals) } else { Err(AdminError::Validation(errors)) }
    }

    fn cross(r: &Resource, merged: Map<String, Value>) -> Result<(), AdminError> {
        match r.validate.map(|f| f(&merged)) {
            Some(errors) if !errors.is_empty() => Err(AdminError::Validation(errors)),
            _ => Ok(()),
        }
    }

    async fn check_unique(&self, r: &Resource, input: &Map<String, Value>, ignore: Option<&str>) -> Result<(), AdminError> {
        let mut errors = Vec::new();
        for f in r.fields.iter().filter(|f| f.rules.contains(&Rule::Unique)) {
            let Some(Value::String(s)) = input.get(&f.name).filter(|v| !v.is_null()) else { continue };
            if s.is_empty() { continue; }
            let mut b = db::table(r.table.as_str()).filter(col(f.name.as_str()).eq(s.as_str()));
            if let Some(id) = ignore { b = b.filter(!self.key(r, id)?); }
            if b.count().await? > 0 { errors.push((f.name.clone(), "Already taken.".to_owned())); }
        }
        if errors.is_empty() { Ok(()) } else { Err(AdminError::Validation(errors)) }
    }
}

fn rules(f: &super::Field, v: &Value, fail: &mut impl FnMut(&str)) {
    let size = match v { Value::String(s) => s.chars().count() as i64, Value::Number(n) => n.as_i64().unwrap_or_default(), _ => return };
    let what = if matches!(v, Value::String(_)) { "characters" } else { "value" };
    for rule in &f.rules {
        match rule {
            Rule::Max(n) if size > *n => fail(&format!("Must be at most {n} ({what}).")),
            Rule::Min(n) if size < *n => fail(&format!("Must be at least {n} ({what}).")),
            // ponytail: pattern recompiled per call (validated at register); cache if profiling shows it.
            Rule::Regex(p) => if let Value::String(s) = v { if !regex::Regex::new(p).is_ok_and(|re| re.is_match(s)) { fail("Invalid format."); } },
            _ => {}
        }
    }
}
