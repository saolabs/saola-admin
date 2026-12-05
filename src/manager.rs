//! Màn danh sách và biểu mẫu của khu quản trị theo hợp đồng `EloquentResourceStore` của gói PHP (JSON `management` của component `manager`
//! trong theme): cột, tìm kiếm, sắp xếp, phân trang, thùng rác, thao tác hàng loạt, `revision` chống ghi đè.
//!
//! Ranh giới: gói sở hữu engine (truy vấn từ [`Def`], dựng JSON, trang, API ghi/hàng loạt, kiểm revision). Project sở hữu **dữ liệu**:
//! khai [`Def`] cho từng tài nguyên (`AdminHost::resource`) và ghi thật (`save_record`), tùy chọn/giá trị riêng, nhãn dịch, hộp chi tiết.
use std::collections::BTreeMap;

use laravel::db::{self, Builder, col, values};
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode};
use laravel::str::Uuid;
use laravel::time::Dates;
use laravel::validation::InvalidInput;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::panel::{self, AdminHost, ensure};
use crate::resource::{DynRow, Op};

/// Ngữ cảnh gửi cho `AdminHost::row_details`.
pub struct RowDetailCtx {
    pub can_update: bool,
    /// `{prefix}/{key}/_api`
    pub endpoint: String,
    pub token: String,
    pub locale: String,
}

pub type Options = &'static [(&'static str, &'static str)];

/// Cột danh sách. `sql` là biểu thức chọn dữ liệu; `sort` có thì cột sắp xếp được theo biểu thức đó.
pub struct Col {
    pub key: &'static str,
    pub label: &'static str,
    pub renderer: &'static str,
    pub sql: &'static str,
    pub sort: Option<&'static str>,
    /// Giá trị → khoá nhãn (cột `badge`).
    pub map: Options,
}

/// Trường biểu mẫu.
pub struct Fld {
    pub key: &'static str,
    pub label: &'static str,
    pub ty: &'static str,
    pub required: bool,
    pub write_only: bool,
    pub optional_on_update: bool,
    /// Chỉ nhập khi tạo; sửa thì chỉ đọc.
    pub create_only: bool,
    pub persist: bool,
    pub max_length: i64,
    pub default: &'static str,
    pub options: Options,
    /// Nguồn tuỳ chọn động.
    pub source: &'static str,
    pub span: &'static str,
}

impl Fld {
    pub const fn new(key: &'static str, label: &'static str, ty: &'static str) -> Self {
        Self { key, label, ty, required: false, write_only: false, optional_on_update: false, create_only: false, persist: true, max_length: 255, default: "", options: &[], source: "", span: "half" }
    }
}

#[derive(Default)]
pub struct Def {
    pub key: &'static str,
    pub title_key: &'static str,
    /// Mô-đun quyền `saola-permission` (sau `admin`).
    pub module: &'static str,
    pub table: &'static str,
    pub from: &'static str,
    /// `(bảng as bí danh, điều kiện nối)` — nối trái.
    pub joins: &'static [(&'static str, (&'static str, &'static str))],
    pub id: &'static str,
    /// Biểu thức dấu vân tay bản ghi (cho `revision`).
    pub rev: &'static str,
    pub deleted: Option<&'static str>,
    pub cols: &'static [Col],
    pub search: &'static [&'static str],
    pub default_sort: &'static str,
    pub default_desc: bool,
    pub fields: Vec<Fld>,
    pub can_create: bool,
    /// Không có thùng rác: thao tác «xóa» trên dòng xóa hẳn (qua `AdminHost::remove_record`); giá trị là khóa nhãn của hành động.
    pub hard_delete: Option<&'static str>,
    /// Chỉ xem danh sách (không có trang sửa); cột nêu ở `detail_view` mở hộp chi tiết thay cho liên kết sửa.
    pub list_only: bool,
    /// `(khóa cột, khóa view)`: cột hiển thị bằng view riêng của project (vd hộp chi tiết Góp ý).
    pub detail_view: Option<(&'static str, &'static str)>,
}


fn fail(field: &str, message: &str) -> laravel::Error {
    InvalidInput::new().with(field, message).into()
}

fn sha(input: &str) -> String {
    Sha256::digest(input.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn text_of(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Giá trị ô theo kiểu hiển thị (như `EloquentResourceStore::listing`).
fn cell<H: AdminHost>(host: &H, c: &Col, raw: &Value, locale: &str) -> String {
    let text = text_of(raw);
    match c.renderer {
        "date" => text.parse::<laravel::time::Timestamp>().ok().and_then(|t| t.in_tz("Asia/Ho_Chi_Minh").ok()).map(|l| l.format("%Y-%m-%d")).unwrap_or_default(),
        "number" => text.parse::<f64>().map(|n| format!("{n:.0}")).unwrap_or_default(),
        "badge" => c.map.iter().find(|(v, _)| *v == text).map(|(_, l)| host.translate(l, locale)).unwrap_or(text),
        _ => text,
    }
}

fn base(d: &Def) -> Builder {
    let mut b = db::table(d.from);
    for (table, (l, r)) in d.joins {
        b = b.left_join(*table, col(*l).eq(col(*r)));
    }
    let mut items: Vec<_> = vec![db::raw!(laravel::db::sqlx::AssertSqlSafe(d.id.to_owned())).alias("id"), db::raw!(laravel::db::sqlx::AssertSqlSafe(d.rev.to_owned())).alias("__rev")];
    if let Some(del) = d.deleted {
        items.push(db::raw!(laravel::db::sqlx::AssertSqlSafe(format!("({del} IS NOT NULL)"))).alias("__trashed"));
    }
    for c in d.cols {
        items.push(db::raw!(laravel::db::sqlx::AssertSqlSafe(c.sql.to_owned())).alias(c.key));
    }
    b.select(items)
}

#[laravel::query]
pub struct ListParams {
    #[default]
    pub q: String,
    #[default]
    pub search_by: String,
    #[default]
    pub sort: String,
    #[default]
    pub direction: String,
    #[default]
    pub status: String,
    #[default = 1]
    pub page: u64,
    #[default]
    pub per_page: u64,
}

fn qs(pairs: &[(&str, String)]) -> String {
    let enc = |raw: &str| -> String { raw.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect() };
    pairs.iter().map(|(k, v)| format!("{k}={}", enc(v))).collect::<Vec<_>>().join("&")
}

fn path<H: AdminHost>(host: &H, d: &Def) -> String {
    format!("{}/{}", host.prefix(), d.key)
}

fn revision(d: &Def, id: &str, rev: &str) -> String {
    sha(&format!("{}|{id}|{rev}", d.key))
}

/// `management` của màn danh sách.
pub async fn listing<H: AdminHost>(host: &H, d: &Def, user: &H::User, p: &ListParams, token: &str, locale: &str) -> laravel::Result<Value> {
    ensure(host, user, &[d.module], Op::Read).await?;
    let trash_view = d.deleted.is_some() && host.can(user, &[d.module], Op::Restore).await?;
    let status = if p.status == "trash" && trash_view { "trash" } else { "active" };
    if p.status == "trash" && !trash_view {
        return Err(laravel::abort(403));
    }
    let per_page = if [10, 25, 50].contains(&p.per_page) { p.per_page } else { 25 };
    let page_no = p.page.max(1);
    let sort_key = d.cols.iter().find(|c| c.key == p.sort && c.sort.is_some()).map(|c| c.key).unwrap_or(d.default_sort);
    let desc = if p.direction.is_empty() { d.default_desc && p.sort.is_empty() } else { p.direction == "desc" };
    let sort_sql = d.cols.iter().find(|c| c.key == sort_key).and_then(|c| c.sort).unwrap_or(d.id);

    let state = |b: Builder, trashed: bool| match d.deleted {
        Some(del) => b.filter(if trashed { col(del).is_not_null() } else { col(del).is_null() }),
        None => b,
    };
    let active_count = state(base(d), false).count().await?;
    let trash_count = if trash_view { Some(state(base(d), true).count().await?) } else { None };

    let mut b = state(base(d), status == "trash");
    let q = p.q.trim().chars().take(100).collect::<String>();
    let search_cols: Vec<&str> = if let Some(s) = d.search.iter().find(|s| !p.search_by.is_empty() && s.ends_with(p.search_by.as_str())) { vec![*s] } else { d.search.to_vec() };
    if !q.is_empty() && !search_cols.is_empty() {
        let mut cond = None;
        for c in &search_cols {
            let one = col(*c).contains(q.as_str());
            cond = Some(match cond { Some(prev) => prev | one, None => one });
        }
        if let Some(c) = cond {
            b = b.filter(c);
        }
    }
    let ordered = |b: Builder, sql: &str| {
        let raw = db::raw!(laravel::db::sqlx::AssertSqlSafe(sql.to_owned()));
        b.order_by(if desc { raw.desc() } else { raw.asc() })
    };
    b = ordered(ordered(b, sort_sql), d.id);
    let mut page = b.clone().paginate::<DynRow>(per_page).page(page_no).await?;
    if page_no > page.last_page() {
        page = b.paginate::<DynRow>(per_page).page(page.last_page()).await?;
    }
    let (total, last_page) = (page.total(), page.last_page());
    let current = page_no.min(last_page).max(1);
    let items = page.into_items();
    let from = if items.is_empty() { 0 } else { (current - 1) * per_page + 1 };
    let to = if items.is_empty() { 0 } else { from + items.len() as u64 - 1 };

    let may_edit = host.can(user, &[d.module], Op::Update).await?;
    let may_delete = host.can(user, &[d.module], Op::Delete).await?;
    let may_restore = host.can(user, &[d.module], Op::Restore).await?;
    let may_create = d.can_create && host.can(user, &[d.module], Op::Create).await?;
    let sort_dir = if desc { "desc" } else { "asc" };
    let url = |n: u64, over: &[(&str, String)]| -> String {
        let mut pairs: BTreeMap<&str, String> = BTreeMap::new();
        for (k, v) in [("status", status.to_owned()), ("q", q.clone()), ("search_by", p.search_by.clone()), ("sort", sort_key.to_owned()), ("direction", sort_dir.to_owned()), ("per_page", per_page.to_string()), ("page", n.to_string())] {
            pairs.insert(k, v);
        }
        for (k, v) in over {
            pairs.insert(k, v.clone());
        }
        format!("{}?{}", path(host, d), qs(&pairs.into_iter().collect::<Vec<_>>()))
    };
    let list_url = {
        let pairs: Vec<(&str, String)> = [("status", status.to_owned()), ("q", q.clone()), ("sort", sort_key.to_owned()), ("direction", sort_dir.to_owned()), ("per_page", per_page.to_string()), ("page", current.to_string())].into_iter().filter(|(_, v)| !v.is_empty()).collect();
        format!("{}?{}", path(host, d), qs(&pairs))
    };
    let suffix = list_url[path(host, d).len()..].to_owned();

    // Hộp chi tiết theo dòng (project cung cấp, vd nội dung đầy đủ của Góp ý): danh sách chỉ cắt ngắn.
    let ids: Vec<Uuid> = items.iter().filter_map(|r| r.0.get("id").and_then(|v| text_of(v).parse().ok())).collect();
    let ctx = RowDetailCtx { can_update: may_edit, endpoint: format!("{}/_api", path(host, d)), token: token.to_owned(), locale: locale.to_owned() };
    let details = if ids.is_empty() { BTreeMap::new() } else { host.row_details(d, &ids, &ctx).await? };

    let mut rows = Vec::new();
    for r in &items {
        let m = &r.0;
        let id = text_of(m.get("id").unwrap_or(&Value::Null));
        let trashed = m.get("__trashed").and_then(Value::as_bool).unwrap_or(false);
        let mut vals = Map::new();
        for c in d.cols {
            vals.insert(c.key.to_owned(), json!(cell(host, c, m.get(c.key).unwrap_or(&Value::Null), locale)));
        }
        let mut actions = Vec::new();
        if !trashed && !d.list_only {
            actions.push(json!({ "operation": "edit", "labelKey": if may_edit { "admin.resource.edit" } else { "admin.resource.view" }, "url": format!("{}/{}/edit{suffix}", path(host, d), id) }));
        }
        if d.deleted.is_some() {
            if status == "trash" {
                if may_restore {
                    actions.push(json!({ "operation": "restore", "labelKey": "admin.resource.restore", "url": "" }));
                }
            } else if may_delete {
                actions.push(json!({ "operation": "trash", "labelKey": "admin.resource.trash", "url": "" }));
            }
        }
        if let Some(label) = d.hard_delete.filter(|_| may_delete) {
            actions.push(json!({ "operation": "trash", "labelKey": label, "url": "" }));
        }
        let selectable = d.hard_delete.is_none() && actions.iter().any(|a| matches!(a["operation"].as_str(), Some("trash" | "restore")));
        rows.push(json!({ "id": id, "values": vals, "revision": revision(d, &id, &text_of(m.get("__rev").unwrap_or(&Value::Null))), "actions": actions, "selectable": selectable, "detail": details.get(&id).cloned().unwrap_or(Value::Null) }));
    }
    let any_selectable = rows.iter().any(|r| r["selectable"].as_bool().unwrap_or(false));

    let columns: Vec<Value> = d.cols.iter().map(|c| {
        let sort_url = if c.sort.is_some() { url(1, &[("sort", c.key.to_owned()), ("direction", if c.key == sort_key && !desc { "desc" } else { "asc" }.to_owned())]) } else { String::new() };
        json!({ "key": c.key, "labelKey": c.label, "renderer": c.renderer, "sortUrl": sort_url, "view": d.detail_view.filter(|(k, _)| *k == c.key).map_or("", |(_, v)| v) })
    }).collect();
    let sort_options: Vec<Value> = d.cols.iter().filter(|c| c.sort.is_some()).map(|c| json!({ "key": c.key, "labelKey": c.label })).collect();
    let search_options: Vec<Value> = d.cols.iter().filter(|c| d.search.iter().any(|s| s.ends_with(&format!(".{}", c.sql.rsplit('.').next().unwrap_or(c.key))) || c.key == "name")).filter(|c| c.sort.is_some()).map(|c| json!({ "key": c.key, "labelKey": c.label })).collect();

    let mut numbers: Vec<u64> = vec![1, last_page];
    numbers.extend(current.saturating_sub(2).max(1)..=(current + 2).min(last_page));
    numbers.sort_unstable();
    numbers.dedup();
    let mut pages = Vec::new();
    let mut prev = 0;
    for n in numbers {
        if prev != 0 && n > prev + 1 {
            pages.push(json!({ "key": format!("gap-{prev}"), "label": "…", "url": "", "current": false }));
        }
        pages.push(json!({ "key": format!("page-{n}"), "label": n.to_string(), "url": url(n, &[]), "current": n == current }));
        prev = n;
    }
    Ok(json!({
        "schema": 1, "key": d.key, "titleKey": d.title_key, "mode": "list", "endpoint": format!("{}/_api", path(host, d)), "returnUrl": path(host, d), "listUrl": list_url, "csrfToken": token,
        "fields": [], "rows": rows, "columns": columns, "selectable": any_selectable, "status": status,
        "trashUrl": if trash_view { url(1, &[("status", "trash".to_owned())]) } else { String::new() }, "activeUrl": url(1, &[("status", "active".to_owned())]),
        "resetUrl": format!("{}?{}", path(host, d), qs(&[("status", status.to_owned())])),
        "createUrl": if may_create { format!("{}/create{suffix}", path(host, d)) } else { String::new() },
        "counts": { "active": active_count, "trash": trash_count },
        "listing": {
            "action": path(host, d), "locale": "vi", "q": q, "searchBy": p.search_by, "sort": sort_key, "direction": sort_dir,
            "filtered": !q.is_empty() || !p.search_by.is_empty() || sort_key != d.default_sort || desc != d.default_desc || per_page != 25,
            "searchOptions": search_options, "sortOptions": sort_options, "perPage": per_page, "page": current, "total": total, "lastPage": last_page,
            "from": from, "to": to, "pages": pages,
            "previous": if current > 1 { url(current - 1, &[]) } else { String::new() }, "next": if current < last_page { url(current + 1, &[]) } else { String::new() },
        },
    }))
}


/// Tùy chọn của trường select/multiselect: danh sách tĩnh `options`, cộng nguồn động `source` do project cung cấp.
async fn field_options<H: AdminHost>(host: &H, f: &Fld) -> laravel::Result<Vec<Value>> {
    let mut out: Vec<Value> = f.options.iter().map(|(v, l)| json!({ "value": v, "labelKey": l, "label": "" })).collect();
    if !f.source.is_empty() {
        out.extend(host.field_options(f).await?);
    }
    Ok(out)
}

/// `management` của màn tạo/sửa.
pub async fn editor<H: AdminHost>(host: &H, d: &Def, user: &H::User, id: Option<Uuid>, token: &str, list_query: &str, locale: &str) -> laravel::Result<Value> {
    ensure(host, user, &[d.module], Op::Read).await?;
    let (row, can_save) = match id {
        Some(id) => {
            let row = base(d).filter(col(d.id).eq(id)).first::<DynRow>().await?.ok_or_else(|| laravel::abort(404))?.0;
            if row.get("__trashed").and_then(Value::as_bool).unwrap_or(false) {
                return Err(laravel::abort(404));
            }
            (Some(row), host.can(user, &[d.module], Op::Update).await? && !d.fields.is_empty())
        }
        None => {
            if !(d.can_create && host.can(user, &[d.module], Op::Create).await?) {
                return Err(laravel::abort(403));
            }
            (None, true)
        }
    };
    let values = match (&row, id) { (Some(r), Some(i)) => host.record_values(d, r, i).await?, _ => Map::new() };
    let mut fields = Vec::new();
    for f in &d.fields {
        let read_only = !can_save || (f.create_only && id.is_some());
        let multi = f.ty == "multiselect";
        let mut value = if f.write_only { json!("") } else { values.get(f.key).cloned().unwrap_or_else(|| if multi || f.ty == "matrix" { json!([]) } else if f.ty == "boolean" { json!(false) } else { json!(f.default) }) };
        if f.ty == "boolean" {
            value = json!(value.as_bool().unwrap_or(false));
        }
        let options = if matches!(f.ty, "select" | "multiselect") { field_options(host, f).await? } else { vec![] };
        let selected = |o: &Value| match &value { Value::Array(a) => a.iter().any(|x| x == &o["value"]), other => text_of(other) == text_of(&o["value"]) };
        let options: Vec<Value> = options.into_iter().map(|mut o| { o["selected"] = json!(selected(&o)); o }).collect();
        let required = f.required && !(id.is_some() && f.optional_on_update);
        fields.push(json!({
            "key": f.key, "labelKey": f.label, "type": f.ty, "template": if f.ty == "multiselect" && !f.source.is_empty() { "checkboxes" } else { f.ty }, "value": value, "readOnly": read_only, "required": required, "writeOnly": f.write_only,
            "maxLength": f.max_length, "nullable": false, "helpKey": if id.is_some() && f.write_only && f.optional_on_update { "admin.resource.keep_password" } else { "" },
            "tagText": "", "previewUrl": "", "commands": [], "section": "main", "span": if f.ty == "textarea" { "full" } else { f.span }, "view": "", "rules": [], "messages": {},
            "placeholderKey": "", "rows": 6, "min": "", "max": "", "step": "any", "maxItems": 50, "itemMaxLength": 100, "matrix": if f.ty == "matrix" { host.field_matrix(&value, locale).await? } else { Value::Null }, "options": options,
        }));
    }
    let groups = if fields.is_empty() { json!([]) } else { json!([{ "key": "main", "labelKey": "", "descriptionKey": "", "fields": fields }]) };
    let revision_value = match (&row, id) { (Some(r), Some(i)) => revision(d, &i.to_string(), &text_of(r.get("__rev").unwrap_or(&Value::Null))), _ => String::new() };
    let endpoint = format!("{}/_api{}", path(host, d), id.map(|i| format!("/{i}")).unwrap_or_default());
    Ok(json!({
        "schema": 1, "key": d.key, "titleKey": d.title_key, "mode": if id.is_some() { "edit" } else { "create" }, "endpoint": endpoint, "returnUrl": path(host, d),
        "listUrl": format!("{}{list_query}", path(host, d)), "csrfToken": token, "fields": fields, "rows": [], "columns": [], "id": id.map(|i| i.to_string()),
        "canSave": can_save, "groups": groups, "firstSection": "main", "formLayout": "sections", "sections": [{ "key": "main", "labelKey": "", "descriptionKey": "" }],
        "mediaEditor": null, "revision": revision_value,
    }))
}


fn find<H: AdminHost>(host: &H, key: &str) -> laravel::Result<Def> {
    host.resource(key).ok_or_else(|| laravel::abort(404))
}

fn token_of(request: &Request) -> String {
    request.session().ok().map(|s| s.token()).unwrap_or_default()
}

/// `GET {prefix}/{key}`: danh sách.
pub async fn list_page<H: AdminHost>(host: &H, request: &Request, user: &H::User, key: &str, p: &ListParams) -> laravel::Result<Response> {
    let d = find(host, key)?;
    let management = listing(host, &d, user, p, &token_of(request), &panel::ui_locale(host, request, &["vi", "en"], "vi")).await?;
    panel::page(host, request, user, d.key, "resource", d.title_key, json!({ "management": management, "screen": "" })).await
}

/// `GET {prefix}/{key}/create`.
pub async fn create_page<H: AdminHost>(host: &H, request: &Request, user: &H::User, key: &str) -> laravel::Result<Response> {
    let d = find(host, key)?;
    let suffix = request.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
    let management = editor(host, &d, user, None, &token_of(request), &suffix, &panel::ui_locale(host, request, &["vi", "en"], "vi")).await?;
    panel::page(host, request, user, d.key, "resource", d.title_key, json!({ "management": management, "screen": "" })).await
}

/// `GET {prefix}/{key}/{id}/edit`.
pub async fn edit_page<H: AdminHost>(host: &H, request: &Request, user: &H::User, key: &str, id: Uuid) -> laravel::Result<Response> {
    let d = find(host, key)?;
    let suffix = request.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
    let management = editor(host, &d, user, Some(id), &token_of(request), &suffix, &panel::ui_locale(host, request, &["vi", "en"], "vi")).await?;
    panel::page(host, request, user, d.key, "resource", d.title_key, json!({ "management": management, "screen": "" })).await
}

// ---------------------------------------------------------------------------
// Ghi
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteBody {
    pub values: Map<String, Value>,
    #[serde(rename = "requestId", default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub revision: Option<String>,
}


async fn current_revision(d: &Def, id: Uuid) -> laravel::Result<Option<(String, bool)>> {
    Ok(base(d).filter(col(d.id).eq(id)).first::<DynRow>().await?.map(|r| {
        let m = r.0;
        (revision(d, &id.to_string(), &text_of(m.get("__rev").unwrap_or(&Value::Null))), m.get("__trashed").and_then(Value::as_bool).unwrap_or(false))
    }))
}

/// Thân JSON của lời gọi ghi (`{values, requestId|revision}`); sai dạng → 422.
fn body<T: serde::de::DeserializeOwned>(request: &Request) -> laravel::Result<T> {
    let bytes = request.content().ok_or_else(|| fail("body", "Cần thân JSON."))?;
    serde_json::from_slice(bytes).map_err(|_| fail("body", "Thân JSON không hợp lệ."))
}


/// `POST {prefix}/{key}/_api`.
pub async fn api_create<H: AdminHost>(host: &H, user: &H::User, key: &str, request: &Request) -> laravel::Result<Response> {
    let body: WriteBody = body(request)?;
    let d = find(host, key)?;
    if !d.can_create {
        return Err(laravel::abort(404));
    }
    ensure(host, user, &[d.module], Op::Create).await?;
    body.request_id.as_deref().filter(|r| !r.is_empty()).ok_or_else(|| fail("requestId", "Thiếu mã yêu cầu."))?;
    let id = host.save_record(&d, user, None, &body.values).await?;
    Ok((StatusCode::CREATED, Json(json!({ "schema": 1, "redirect": path(host, &d), "id": id.to_string(), "replayed": false }))).into_response())
}

/// `PUT {prefix}/{key}/_api/{id}`.
pub async fn api_update<H: AdminHost>(host: &H, user: &H::User, key: &str, id: Uuid, request: &Request) -> laravel::Result<Response> {
    let body: WriteBody = body(request)?;
    let d = find(host, key)?;
    ensure(host, user, &[d.module], Op::Update).await?;
    let (rev, trashed) = current_revision(&d, id).await?.ok_or_else(|| laravel::abort(404))?;
    if trashed || body.revision.as_deref() != Some(rev.as_str()) {
        return Err(laravel::abort_with(409, "Resource conflict."));
    }
    host.save_record(&d, user, Some(id), &body.values).await?;
    Ok(Json(json!({ "schema": 1, "redirect": path(host, &d), "id": id.to_string() })).into_response())
}

#[derive(Debug, Deserialize)]
pub struct Item {
    pub id: String,
    pub revision: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BulkBody {
    pub operation: String,
    pub items: Vec<Item>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OneBody {
    pub revision: String,
}


async fn transition<H: AdminHost>(host: &H, d: &Def, user: &H::User, operation: &str, items: &[Item]) -> laravel::Result<Response> {
    if d.hard_delete.is_some() {
        // Không có thùng rác: thao tác "trash" của nút trên dòng là xóa hẳn (project quyết định điều kiện qua `remove_record`).
        if operation != "trash" {
            return Err(laravel::abort(404));
        }
        ensure(host, user, &[d.module], Op::Delete).await?;
        for it in items.iter().take(1) {
            let id: Uuid = it.id.parse().map_err(|_| laravel::abort(404))?;
            let (rev, _) = current_revision(d, id).await?.ok_or_else(|| laravel::abort(404))?;
            if rev != it.revision {
                return Err(laravel::abort_with(409, "Resource conflict."));
            }
            host.remove_record(d, id).await?;
        }
        return Ok(Json(json!({ "schema": 1, "affected": 1 })).into_response());
    }
    let del = d.deleted.ok_or_else(|| laravel::abort(404))?;
    let op = match operation { "trash" => Op::Delete, "restore" => Op::Restore, _ => return Err(laravel::abort(404)) };
    ensure(host, user, &[d.module], op).await?;
    if items.is_empty() || items.len() > 50 {
        return Err(fail("items", "Chọn từ 1 đến 50 bản ghi."));
    }
    let mut ids = Vec::new();
    for it in items {
        let id: Uuid = it.id.parse().map_err(|_| laravel::abort(404))?;
        let (rev, trashed) = current_revision(d, id).await?.ok_or_else(|| laravel::abort(404))?;
        if rev != it.revision || trashed != (operation == "restore") {
            return Err(laravel::abort_with(409, "Resource conflict."));
        }
        ids.push(id);
    }
    let now = laravel::now();
    let column = del.rsplit('.').next().unwrap_or("deleted_at");
    for id in &ids {
        let t = db::table(d.table).filter(col("id").eq(*id));
        if operation == "trash" {
            t.update(values! { deleted_at: &now, updated_at: &now }).await?;
        } else {
            t.update(values! { deleted_at: None::<laravel::time::Timestamp>, updated_at: &now }).await?;
        }
    }
    let _ = column;
    Ok(Json(json!({ "schema": 1, "affected": ids.len() })).into_response())
}


/// `POST {prefix}/{key}/_api/bulk`.
pub async fn api_bulk<H: AdminHost>(host: &H, user: &H::User, key: &str, request: &Request) -> laravel::Result<Response> {
    let body: BulkBody = body(request)?;
    let d = find(host, key)?;
    transition(host, &d, user, &body.operation, &body.items).await
}

/// `POST {prefix}/{key}/_api/{id}/{operation}`.
pub async fn api_state<H: AdminHost>(host: &H, user: &H::User, key: &str, id: String, operation: &str, request: &Request) -> laravel::Result<Response> {
    let body: OneBody = body(request)?;
    let d = find(host, key)?;
    transition(host, &d, user, operation, &[Item { id, revision: body.revision }]).await
}
