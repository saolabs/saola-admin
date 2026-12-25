//! Quản lý ngôn ngữ của khu quản trị theo hợp đồng `LocaleManager`/`LanguageExchange`/`LanguagesController` của gói PHP: chính sách
//! ngôn ngữ và từ điển ở bảng `saola_*`, xuất file JSON → xem trước → bản nháp → xuất bản theo lô.
//!
//! Ranh giới: gói sở hữu bảng, chính sách, vòng trao đổi và trang; project sở hữu **nguồn từ điển runtime** (nạp `lang/*.json` vào DB,
//! làm nóng bộ nhớ đệm sau khi xuất bản) và danh tính người thao tác, đều qua [`AdminHost`].
use std::collections::{BTreeMap, BTreeSet};

use laravel::db::{self, col, values};
use laravel::http::{IntoResponse, Json, Request, Response};
use laravel::validation::InvalidInput;
use saola_kit::i18n::{ClientCatalogs, LanguageJson, LanguageTree};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::panel::{self, AdminHost, ensure};
use crate::resource::Op;

pub mod store;

const MAX_BYTES: usize = 2_097_152;
const MAX_KEYS: usize = 10_000;
const TTL: i64 = 604_800;

pub fn sha(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn params(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b':' && b.get(i + 1).is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_') {
            let start = i + 1;
            let mut j = start;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
                j += 1;
            }
            out.insert(text[start..j].to_owned());
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Chính sách ngôn ngữ (LocaleManager)
// ---------------------------------------------------------------------------

fn locale_code_ok(code: &str) -> bool {
    let parts: Vec<&str> = code.split(['-', '_']).collect();
    code.len() <= 40
        && parts.first().is_some_and(|p| (2..=3).contains(&p.len()) && p.chars().all(|c| c.is_ascii_alphabetic()))
        && parts[1..].iter().all(|p| (2..=8).contains(&p.len()) && p.chars().all(|c| c.is_ascii_alphanumeric()))
}

fn bad(field: &str, message: &str) -> laravel::Error {
    InvalidInput::new().with(field, message).into()
}

fn str_list(v: &Value, key: &str) -> Vec<String> {
    v[key].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

/// Trạng thái chính sách + danh sách ngôn ngữ (như `LocaleManager::state`).
pub async fn state() -> laravel::Result<Value> {
    let row = db::table("saola_language_settings").select(("revision", "document")).filter(col("id").eq(1)).first::<(i64, String)>().await?;
    let revision = row.as_ref().map(|r| r.0).unwrap_or(0);
    let doc: Value = row.and_then(|r| serde_json::from_str(&r.1).ok()).unwrap_or(json!({}));
    let ui_default = doc["uiDefault"].as_str().unwrap_or("vi").to_owned();
    let ui_fallback = doc["uiFallback"].as_str().unwrap_or("vi").to_owned();
    let content_default = doc["contentDefault"].as_str().unwrap_or("vi").to_owned();
    let content_locales: Vec<String> = if doc["contentLocales"].is_array() { str_list(&doc, "contentLocales") } else { vec!["vi".into(), "en".into()] };
    let ui_disabled = str_list(&doc, "uiDisabled");
    let mut locales: BTreeMap<String, Value> = BTreeMap::new();
    for (code, name, country, currency, rev) in db::table("saola_locales").select(("code", "name", "country", "currency", "published_revision")).order_by("code").get::<(String, Option<String>, Option<String>, Option<String>, i64)>().await? {
        locales.insert(code.clone(), json!({ "code": code, "name": name.unwrap_or_else(|| code.clone()), "country": country.unwrap_or_default(), "currency": currency.unwrap_or_default(), "revision": rev,
            "uiEnabled": !ui_disabled.contains(&code), "contentEnabled": content_locales.contains(&code) }));
    }
    for code in &content_locales {
        locales.entry(code.clone()).or_insert_with(|| json!({ "code": code, "name": code, "country": "", "currency": "", "revision": 0, "uiEnabled": true, "contentEnabled": true }));
    }
    Ok(json!({ "revision": revision, "uiDefault": ui_default, "uiFallback": ui_fallback, "contentDefault": content_default, "locales": locales.into_values().collect::<Vec<_>>() }))
}

/// Ngôn ngữ giao diện bật và đã có từ điển.
pub async fn ui_locales() -> Vec<Value> {
    state().await.ok().and_then(|s| s["locales"].as_array().cloned()).unwrap_or_default().into_iter().filter(|l| l["uiEnabled"] == true && l["revision"].as_i64().unwrap_or(0) > 0).collect()
}

async fn update_policy(revision: i64, input: &Value) -> laravel::Result<Value> {
    let (ui_default, ui_fallback, content_default) = (input["uiDefault"].as_str().unwrap_or(""), input["uiFallback"].as_str().unwrap_or(""), input["contentDefault"].as_str().unwrap_or(""));
    let list = input["locales"].as_array().ok_or_else(|| bad("locales", "Cần danh sách ngôn ngữ."))?;
    if list.len() > 100 {
        return Err(bad("locales", "Tối đa 100 ngôn ngữ."));
    }
    let current = state().await?;
    let mut rows: BTreeMap<String, Value> = current["locales"].as_array().cloned().unwrap_or_default().into_iter().map(|l| (l["code"].as_str().unwrap_or_default().to_owned(), l)).collect();
    let mut seen = BTreeSet::new();
    for row in list {
        let code = row["code"].as_str().unwrap_or_default();
        if !locale_code_ok(code) || row["name"].as_str().is_none_or(|n| n.trim().is_empty() || n.chars().count() > 100) {
            return Err(bad("locales", "Mã hoặc tên ngôn ngữ không hợp lệ."));
        }
        let (country, currency) = (row["country"].as_str().unwrap_or(""), row["currency"].as_str().unwrap_or(""));
        if !(country.is_empty() || (country.len() == 2 && country.chars().all(|c| c.is_ascii_uppercase()))) || !(currency.is_empty() || (currency.len() == 3 && currency.chars().all(|c| c.is_ascii_uppercase()))) {
            return Err(bad("locales", "Mã quốc gia/tiền tệ không hợp lệ."));
        }
        if !row["uiEnabled"].is_boolean() || !row["contentEnabled"].is_boolean() {
            return Err(bad("locales", "Cần cờ bật/tắt dạng đúng/sai."));
        }
        if !seen.insert(code.to_ascii_lowercase().replace('_', "-")) {
            return Err(bad("locales", "Trùng mã ngôn ngữ."));
        }
        let mut merged = rows.get(code).cloned().unwrap_or(json!({ "revision": 0 }));
        for k in ["code", "name", "country", "currency", "uiEnabled", "contentEnabled"] {
            merged[k] = row[k].clone();
        }
        rows.insert(code.to_owned(), merged);
    }
    for (key, code) in [("uiDefault", ui_default), ("uiFallback", ui_fallback)] {
        let ok = rows.get(code).is_some_and(|r| r["uiEnabled"] == true && r["revision"].as_i64().unwrap_or(0) >= 1);
        if !ok {
            return Err(bad(key, "Chọn ngôn ngữ đang bật và đã có từ điển xuất bản."));
        }
    }
    if rows.get(content_default).is_none_or(|r| r["contentEnabled"] != true) {
        return Err(bad("contentDefault", "Ngôn ngữ nội dung mặc định phải được bật."));
    }
    let actual = db::table("saola_language_settings").select(("revision",)).filter(col("id").eq(1)).first::<(i64,)>().await?;
    if actual.map(|r| r.0).unwrap_or(0) != revision {
        return Err(laravel::abort_with(409, "Locale settings changed; reload before saving."));
    }
    let (mut disabled, mut content) = (Vec::new(), Vec::new());
    for (code, row) in &rows {
        let (name, country, currency) = (row["name"].as_str().unwrap_or(code), row["country"].as_str().unwrap_or(""), row["currency"].as_str().unwrap_or(""));
        let (country, currency) = ((!country.is_empty()).then_some(country), (!currency.is_empty()).then_some(currency));
        if db::table("saola_locales").filter(col("code").eq(code.as_str())).exists().await? {
            db::table("saola_locales").filter(col("code").eq(code.as_str())).update(values! { name: name, country: country, currency: currency }).await?;
        } else {
            db::table("saola_locales").insert(values! { code: code.as_str(), published_revision: 0, name: name, country: country, currency: currency }).await?;
        }
        if row["uiEnabled"] != true {
            disabled.push(code.clone());
        }
        if row["contentEnabled"] == true {
            content.push(code.clone());
        }
    }
    let document = json!({ "uiDefault": ui_default, "uiFallback": ui_fallback, "contentDefault": content_default, "uiDisabled": disabled, "contentLocales": content }).to_string();
    if actual.is_none() {
        db::table("saola_language_settings").insert(values! { id: 1, revision: 1, document: document.as_str() }).await?;
    } else if db::table("saola_language_settings").filter(col("id").eq(1) & col("revision").eq(revision)).update(values! { revision: revision + 1, document: document.as_str() }).await? != 1 {
        return Err(laravel::abort_with(409, "Locale settings changed; reload before saving."));
    }
    state().await
}

// ---------------------------------------------------------------------------
// Trao đổi: xuất → xem trước → nháp → xuất bản (LanguageExchange)
// ---------------------------------------------------------------------------

fn now_secs() -> i64 {
    // qua `laravel::now()` để test đóng băng/du hành thời gian được (hết hạn lô xuất/nhập)
    laravel::now().timestamp().as_second()
}

fn uuid() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("OS CSPRNG");
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex::encode(b);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

type Flat = BTreeMap<String, String>;

async fn catalog() -> laravel::Result<BTreeMap<String, (String, String)>> {
    Ok(db::table("saola_translation_keys").select(("path", "source_text", "source_hash")).get::<(String, String, String)>().await?.into_iter().map(|(p, t, h)| (p, (t, h))).collect())
}

async fn db_flat(locale: &str) -> laravel::Result<(i64, Flat)> {
    let revision = db::table("saola_locales").select(("published_revision",)).filter(col("code").eq(locale)).first::<(i64,)>().await?.map(|r| r.0).unwrap_or(0);
    let rows = db::table("saola_translation_values as v")
        .join("saola_translation_keys as k", col("k.id").eq(col("v.key_id")))
        .select(("k.path", "v.published_value"))
        .filter(col("v.locale").eq(locale) & col("v.published_value").is_not_null())
        .get::<(String, Option<String>)>()
        .await?;
    Ok((revision, rows.into_iter().filter_map(|(p, v)| v.map(|v| (p, v))).collect()))
}

fn hash_value(v: &Value) -> String {
    sha(&v.to_string())
}

async fn insert_batch(kind: &str, locale: &str, actor: &str, status: &str, revision: i64, payload: &Value, identity: &str) -> laravel::Result<String> {
    let id = uuid();
    let now = laravel::now();
    let text = payload.to_string();
    let expires = now_secs() + TTL;
    db::table("saola_language_batches").insert(values! { id: id.as_str(), kind: kind, locale: locale, actor: actor, status: status, base_revision: revision, identity_hash: identity, payload: text.as_str(), expires_at: expires, created_at: &now }).await?;
    Ok(id)
}

struct Batch {
    id: String,
    locale: String,
    status: String,
    base_revision: i64,
    result_revision: Option<i64>,
    expires_at: i64,
    payload: Value,
}

async fn find_batch(id: &str, actor: &str, kind: &str, expires: bool) -> laravel::Result<Batch> {
    let r = db::table("saola_language_batches")
        .select(("id", "locale", "status", "base_revision", "result_revision", "expires_at", "payload"))
        .filter(col("id").eq(id) & col("actor").eq(actor) & col("kind").eq(kind))
        .first::<(String, String, String, i64, Option<i64>, i64, String)>()
        .await?
        .ok_or_else(|| laravel::abort(404))?;
    let b = Batch { id: r.0, locale: r.1, status: r.2, base_revision: r.3, result_revision: r.4, expires_at: r.5, payload: serde_json::from_str(&r.6).unwrap_or(Value::Null) };
    if expires {
        not_expired(&b)?;
    }
    Ok(b)
}

fn not_expired(b: &Batch) -> laravel::Result<()> {
    if b.expires_at <= now_secs() {
        return Err(laravel::abort_with(410, "Language batch expired. Export/preview again."));
    }
    Ok(())
}

fn report(b: &Batch) -> Value {
    let p = &b.payload;
    json!({ "batch": b.id, "locale": b.locale, "status": b.status, "base_revision": b.base_revision, "result_revision": b.result_revision,
        "changes": if p["changes"].is_object() { p["changes"].clone() } else { json!({}) }, "unchanged": p["unchanged"].as_array().cloned().unwrap_or_default(),
        "untranslated": p["untranslated"].as_array().cloned().unwrap_or_default(), "unknown": p["unknown"].as_array().cloned().unwrap_or_default(),
        "conflicts": p["conflicts"].as_array().cloned().unwrap_or_default() })
}

/// Khoá có giá trị hoặc văn bản gốc đã đổi từ lúc xuất là xung đột; phần còn lại vẫn nhập được.
async fn split(changes: &Map<String, Value>, baseline: &Value, catalog: &BTreeMap<String, (String, String)>, locale: &str) -> laravel::Result<(Map<String, Value>, Vec<Value>)> {
    let current = if db::table("saola_locales").filter(col("code").eq(locale)).exists().await? { db_flat(locale).await?.1 } else { Flat::new() };
    let (mut keep, mut conflicts) = (Map::new(), Vec::new());
    for (path, value) in changes {
        let value_moved = current.get(path).map(String::as_str) != baseline["values"][path].as_str();
        let source_moved = baseline["source_hashes"][path].as_str().is_some_and(|h| catalog.get(path).map(|c| c.1.as_str()) != Some(h));
        if value_moved || source_moved { conflicts.push(json!(path)) } else { keep.insert(path.clone(), value.clone()); }
    }
    Ok((keep, conflicts))
}

pub async fn export<H: AdminHost>(host: &H, locale: &str, actor: &str) -> laravel::Result<Value> {
    let (revision, values) = db_flat(locale).await?;
    let cat = catalog().await?;
    let template: Flat = cat.iter().map(|(p, (text, _))| (p.clone(), values.get(p).cloned().unwrap_or_else(|| text.clone()))).collect();
    let hashes: BTreeMap<&String, &String> = cat.iter().map(|(p, (_, h))| (p, h)).collect();
    let catalog_hash = hash_value(&json!(cat.iter().map(|(p, (t, h))| (p, [t, h])).collect::<BTreeMap<_, _>>()));
    let payload = json!({ "source_locale": host.source_locale(), "catalog_hash": catalog_hash, "values": values, "template": template, "source_hashes": hashes });
    let id = insert_batch("export", locale, actor, "exported", revision, &payload, &uuid()).await?;
    let tree = LanguageTree::nest(&template).map_err(|e| laravel::Error::msg(e.to_string()))?;
    Ok(json!({ "batch": id, "revision": revision, "tree": tree }))
}

pub async fn preview<H: AdminHost>(host: &H, locale: &str, json_text: &str, actor: &str, export_id: &str, confirm: &[String]) -> laravel::Result<Value> {
    let tree = LanguageJson::decode(json_text, MAX_BYTES, MAX_KEYS).map_err(|e| bad("json", &e.to_string()))?;
    let flat = LanguageTree::flatten(&tree).map_err(|e| bad("json", &e.to_string()))?;
    let mut confirm = confirm.to_vec();
    confirm.sort();
    let baseline = find_batch(export_id, actor, "export", false).await?;
    if baseline.locale != locale {
        return Err(bad("json", "Bản xuất thuộc ngôn ngữ khác."));
    }
    let identity = hash_value(&json!([export_id, sha(json_text), confirm]));
    if let Some(existing) = db::table("saola_language_batches").select(("id",)).filter(col("identity_hash").eq(identity.as_str())).first::<(String,)>().await? {
        let b = find_batch(&existing.0, actor, "import", false).await?;
        if b.status == "published" {
            return Ok(report(&b));
        }
        not_expired(&baseline)?;
        let mut r = report(&b);
        let cat = catalog().await?;
        let (keep, late) = split(r["changes"].as_object().unwrap_or(&Map::new()), &baseline.payload, &cat, locale).await?;
        r["changes"] = Value::Object(keep);
        if let Some(c) = r["conflicts"].as_array_mut() {
            for l in late {
                if !c.contains(&l) { c.push(l); }
            }
        }
        return Ok(r);
    }
    not_expired(&baseline)?;
    if baseline.payload["source_locale"] != host.source_locale() {
        return Err(laravel::abort_with(409, "Language import conflict: source locale changed. Export/preview again."));
    }
    let cat = catalog().await?;
    for path in &confirm {
        if !flat.contains_key(path) {
            return Err(bad("json", "Xác nhận nguồn phải trỏ tới khoá có trong tệp nhập."));
        }
    }
    let (mut changes, mut unchanged, mut untranslated, mut unknown) = (Map::new(), Vec::new(), Vec::new(), Vec::new());
    for (path, value) in &flat {
        let Some((source, _)) = cat.get(path) else { unknown.push(json!(path)); continue };
        if params(source) != params(value) {
            return Err(bad("json", &format!("Tham số khác nhau ở khoá {path}")));
        }
        let missing = baseline.payload["values"].get(path).is_none();
        if missing && value == source && !confirm.contains(path) {
            untranslated.push(json!(path));
        } else if !missing && baseline.payload["values"][path].as_str() == Some(value) {
            unchanged.push(json!(path));
        } else {
            changes.insert(path.clone(), json!(value));
        }
    }
    let (changes, conflicts) = split(&changes, &baseline.payload, &cat, locale).await?;
    let draft = json!({ "source_locale": host.source_locale(), "catalog_hash": baseline.payload["catalog_hash"], "export_id": export_id, "changes": changes, "unchanged": unchanged,
        "untranslated": untranslated, "unknown": unknown, "conflicts": conflicts, "baseline": export_id });
    let (revision, _) = db_flat(locale).await?;
    let id = insert_batch("import", locale, actor, "preview", revision, &draft, &identity).await?;
    Ok(report(&find_batch(&id, actor, "import", true).await?))
}

async fn publish_changes(locale: &str, changes: &Flat, expected: i64) -> laravel::Result<i64> {
    let revision = db::table("saola_locales").select(("published_revision",)).filter(col("code").eq(locale)).first::<(i64,)>().await?.map(|r| r.0).unwrap_or(0);
    if revision != expected {
        return Err(laravel::abort_with(409, "Language revision conflict. Refresh the preview before publishing."));
    }
    let cat = db::table("saola_translation_keys").select(("id", "path", "source_text")).get::<(i64, String, String)>().await?;
    let by_path: BTreeMap<&str, (i64, &str)> = cat.iter().map(|(i, p, t)| (p.as_str(), (*i, t.as_str()))).collect();
    let mut changed = false;
    for (path, value) in changes {
        let (key_id, source) = by_path.get(path.as_str()).copied().ok_or_else(|| bad("json", &format!("Khoá không tồn tại: {path}")))?;
        if params(source) != params(value) {
            return Err(bad("json", &format!("Tham số khác nhau ở khoá {path}")));
        }
        let current = db::table("saola_translation_values").select(("published_value", "origin", "needs_review")).filter(col("key_id").eq(key_id) & col("locale").eq(locale)).first::<(Option<String>, String, bool)>().await?;
        match current {
            Some((v, o, nr)) if v.as_deref() == Some(value.as_str()) && o == "import" && !nr => continue,
            Some(_) => {
                db::table("saola_translation_values").filter(col("key_id").eq(key_id) & col("locale").eq(locale)).update(values! { published_value: value.as_str(), origin: "import", needs_review: false, seed_hash: None::<&str> }).await?;
            }
            None => {
                db::table("saola_translation_values").insert(values! { key_id: key_id, locale: locale, published_value: value.as_str(), origin: "import", needs_review: false }).await?;
            }
        }
        changed = true;
    }
    if changed {
        db::table("saola_locales").filter(col("code").eq(locale)).update(values! { published_revision: revision + 1 }).await?;
    }
    Ok(revision + i64::from(changed))
}

pub async fn apply<H: AdminHost>(host: &H, id: &str, actor: &str, publish: bool) -> laravel::Result<Value> {
    let batch = find_batch(id, actor, "import", false).await?;
    if batch.status == "published" {
        return Ok(report(&batch));
    }
    not_expired(&batch)?;
    let mut payload = batch.payload.clone();
    if payload["source_locale"] != host.source_locale() {
        return Err(laravel::abort_with(409, "Language import conflict: source locale changed. Export/preview again."));
    }
    let baseline = find_batch(payload["export_id"].as_str().unwrap_or_default(), actor, "export", false).await?;
    let cat = catalog().await?;
    let (keep, late) = split(payload["changes"].as_object().unwrap_or(&Map::new()), &baseline.payload, &cat, &batch.locale).await?;
    payload["changes"] = Value::Object(keep.clone());
    let mut conflicts = payload["conflicts"].as_array().cloned().unwrap_or_default();
    for l in late {
        if !conflicts.contains(&l) { conflicts.push(l); }
    }
    payload["conflicts"] = json!(conflicts);
    let text = payload.to_string();
    if publish {
        let (revision, _) = db_flat(&batch.locale).await?;
        let flat: Flat = keep.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned()))).collect();
        let result = publish_changes(&batch.locale, &flat, revision).await?;
        let now = laravel::now();
        db::table("saola_language_batches").filter(col("id").eq(id)).update(values! { status: "published", result_revision: result, published_at: &now, payload: text.as_str() }).await?;
        host.dictionary_changed().await?;
    } else {
        db::table("saola_language_batches").filter(col("id").eq(id)).update(values! { status: "draft", payload: text.as_str() }).await?;
    }
    Ok(report(&find_batch(id, actor, "import", false).await?))
}

async fn recent(actor: &str) -> laravel::Result<Vec<Value>> {
    let rows = db::table("saola_language_batches").select(("id", "kind", "locale", "status", "base_revision", "created_at", "expires_at")).filter(col("actor").eq(actor)).order_by(col("created_at").desc()).limit(20).get::<(String, String, String, String, i64, laravel::time::Timestamp, i64)>().await?;
    Ok(rows.into_iter().map(|(id, kind, locale, status, base, created, expires)| json!({ "batch": id, "kind": kind, "locale": locale, "status": status, "baseRevision": base, "createdAt": created.to_string(), "expired": expires <= now_secs() })).collect())
}

// ---------------------------------------------------------------------------
// HTTP
// ---------------------------------------------------------------------------

const COUNTRIES: [(&str, &str); 32] = [("VN", "Vietnam"), ("US", "United States"), ("GB", "United Kingdom"), ("AU", "Australia"), ("CA", "Canada"), ("SG", "Singapore"), ("FR", "France"), ("DE", "Germany"), ("ES", "Spain"), ("IT", "Italy"), ("PT", "Portugal"), ("BR", "Brazil"), ("MX", "Mexico"), ("NL", "Netherlands"), ("RU", "Russia"), ("UA", "Ukraine"), ("JP", "Japan"), ("KR", "South Korea"), ("CN", "China"), ("TW", "Taiwan"), ("HK", "Hong Kong"), ("TH", "Thailand"), ("ID", "Indonesia"), ("MY", "Malaysia"), ("PH", "Philippines"), ("IN", "India"), ("SA", "Saudi Arabia"), ("AE", "United Arab Emirates"), ("TR", "Turkey"), ("PL", "Poland"), ("SE", "Sweden"), ("CH", "Switzerland")];
const CURRENCIES: [(&str, &str); 26] = [("VND", "Vietnamese dong"), ("USD", "US dollar"), ("EUR", "Euro"), ("GBP", "Pound sterling"), ("JPY", "Japanese yen"), ("KRW", "South Korean won"), ("CNY", "Chinese yuan"), ("TWD", "New Taiwan dollar"), ("HKD", "Hong Kong dollar"), ("SGD", "Singapore dollar"), ("AUD", "Australian dollar"), ("CAD", "Canadian dollar"), ("THB", "Thai baht"), ("IDR", "Indonesian rupiah"), ("MYR", "Malaysian ringgit"), ("PHP", "Philippine peso"), ("INR", "Indian rupee"), ("BRL", "Brazilian real"), ("MXN", "Mexican peso"), ("RUB", "Russian ruble"), ("TRY", "Turkish lira"), ("AED", "UAE dirham"), ("SAR", "Saudi riyal"), ("CHF", "Swiss franc"), ("SEK", "Swedish krona"), ("PLN", "Polish zloty")];

/// Quyền theo thao tác của PHP: view/export = đọc, manage/publish = sửa, import = tạo.
async fn permissions<H: AdminHost>(host: &H, user: &H::User) -> laravel::Result<Value> {
    let (read, update, create) = (host.can(user, &["languages"], Op::Read).await?, host.can(user, &["languages"], Op::Update).await?, host.can(user, &["languages"], Op::Create).await?);
    Ok(json!({ "view": read, "manage": update, "export": read, "import": create, "publish": update }))
}

async fn editor<H: AdminHost>(host: &H, user: &H::User, token: &str) -> laravel::Result<Value> {
    let list = |m: &[(&str, &str)]| m.iter().map(|(c, n)| json!({ "code": c, "name": n })).collect::<Vec<_>>();
    Ok(json!({ "document": state().await?, "reference": { "countries": list(&COUNTRIES), "currencies": list(&CURRENCIES) }, "permissions": permissions(host, user).await?, "csrfToken": token,
        "endpoint": format!("{}/_api/languages", host.prefix()), "maxBytes": MAX_BYTES, "batches": recent(&host.actor(user)).await? }))
}

fn token_of(request: &Request) -> String {
    request.session().ok().map(|s| s.token()).unwrap_or_default()
}

fn json_body(request: &Request, keys: &[&str]) -> laravel::Result<Value> {
    let bytes = request.content().filter(|b| b.len() <= 6 * MAX_BYTES + 65_536).ok_or_else(|| bad("body", "Cần thân JSON."))?;
    let v: Value = serde_json::from_slice(bytes).map_err(|_| bad("body", "Thân JSON không hợp lệ."))?;
    if !v.as_object().is_some_and(|o| o.keys().all(|k| keys.contains(&k.as_str()))) {
        return Err(bad("body", "Trường không được phép."));
    }
    Ok(v)
}

fn private(v: Value) -> Response {
    Json(v).into_response().with_header("cache-control", "private, no-store")
}

/// DB đã có ngôn ngữ nào chưa.
async fn seeded() -> laravel::Result<bool> {
    Ok(db::table("saola_locales").select(("code",)).first::<(String,)>().await?.is_some())
}

/// `GET {prefix}/languages`: trang quản lý ngôn ngữ (lần đầu chưa có ngôn ngữ nào thì project nạp từ điển hạt giống).
pub async fn page<H: AdminHost>(host: &H, request: &Request, user: &H::User) -> laravel::Result<Response> {
    ensure(host, user, &["languages"], Op::Read).await?;
    if !seeded().await? {
        host.seed_languages().await?;
    }
    let editor = editor(host, user, &token_of(request)).await?;
    panel::page(host, request, user, "languages", "languages", "admin.languages.title", json!({ "languageEditor": editor })).await
}

/// `GET|PUT {prefix}/_api/languages`.
pub async fn index<H: AdminHost>(host: &H, user: &H::User, request: &Request) -> laravel::Result<Response> {
    ensure(host, user, &["languages"], Op::Read).await?;
    if request.method().as_str() == "PUT" {
        ensure(host, user, &["languages"], Op::Update).await?;
        let body = json_body(request, &["revision", "uiDefault", "uiFallback", "contentDefault", "locales"])?;
        let revision = body["revision"].as_i64().filter(|r| *r >= 0).ok_or_else(|| bad("revision", "Phiên bản không hợp lệ."))?;
        update_policy(revision, &body).await?;
    }
    Ok(private(json!({ "editor": editor(host, user, &token_of(request)).await? })))
}

/// `POST {prefix}/_api/languages/{locale}/{export|import}`.
pub async fn exchange<H: AdminHost>(host: &H, user: &H::User, locale: &str, operation: &str, request: &Request) -> laravel::Result<Response> {
    ensure(host, user, &["languages"], Op::Read).await?;
    let known = state().await?["locales"].as_array().is_some_and(|l| l.iter().any(|r| r["code"] == locale));
    if !known {
        return Err(laravel::abort(404));
    }
    let actor = host.actor(user);
    let token = token_of(request);
    if operation == "export" {
        json_body(request, &[])?;
        let out = export(host, locale, &actor).await?;
        return Ok(private(json!({ "export": out, "editor": editor(host, user, &token).await? })));
    }
    ensure(host, user, &["languages"], Op::Create).await?;
    let body = json_body(request, &["json", "exportBatch", "confirmSource"])?;
    let (text, export_id) = (body["json"].as_str().ok_or_else(|| bad("json", "Cần nội dung JSON."))?, body["exportBatch"].as_str().ok_or_else(|| bad("exportBatch", "Cần mã bản xuất."))?);
    let confirm = str_list(&body, "confirmSource");
    let out = preview(host, locale, text, &actor, export_id, &confirm).await?;
    Ok(private(json!({ "preview": out, "editor": editor(host, user, &token).await? })))
}

/// `GET|POST {prefix}/_api/languages/batches/{id}`: xem lại hoặc áp dụng một lô nhập.
pub async fn batch<H: AdminHost>(host: &H, user: &H::User, id: &str, request: &Request) -> laravel::Result<Response> {
    ensure(host, user, &["languages"], Op::Create).await?;
    let actor = host.actor(user);
    let existing = find_batch(id, &actor, "import", false).await?;
    let token = token_of(request);
    if request.method().as_str() == "GET" {
        if existing.status != "published" {
            not_expired(&existing)?;
        }
        return Ok(private(json!({ "preview": report(&existing), "editor": editor(host, user, &token).await? })));
    }
    let body = json_body(request, &["publish"])?;
    let publish = body["publish"].as_bool().ok_or_else(|| bad("publish", "Cần giá trị đúng/sai."))?;
    if publish {
        ensure(host, user, &["languages"], Op::Update).await?;
    }
    let out = apply(host, id, &actor, publish).await?;
    Ok(private(json!({ "preview": out, "editor": editor(host, user, &token).await? })))
}

/// `GET {prefix}/_dictionary/{locale}`: từ điển giao diện admin cho một ngôn ngữ (đổi ngôn ngữ tại chỗ); chỉ ngôn ngữ đang bật và đã xuất bản, hoặc ngôn ngữ project khai báo khi DB còn trống.
pub async fn dictionary<H: AdminHost>(host: &H, user: &H::User, locale: &str, request: &Request) -> laravel::Result<Response> {
    if !host.can_access(user).await? {
        return Err(laravel::abort(403));
    }
    // DB chưa nạp ngôn ngữ nào (chưa ai mở trang ngôn ngữ): theo danh sách của project, từ điển lấy thẳng từ tệp.
    let offered = if seeded().await? {
        ui_locales().await.iter().any(|l| l["code"] == locale)
    } else {
        host.locales().await?.list.iter().any(|(code, _)| code == locale)
    };
    if !offered {
        return Err(laravel::abort(404));
    }
    let catalogs = laravel::resolve::<ClientCatalogs>().await?;
    let snapshot = catalogs.snapshot("admin", locale).map_err(|e| laravel::Error::msg(e.to_string()))?;
    if snapshot.revision == 0 {
        return Err(laravel::abort(404));
    }
    // Người dùng đã chọn ngôn ngữ này: nhớ trong phiên để tải lại trang vẫn giữ (khóa như `ResolveUiLocale` của PHP).
    if let Ok(session) = request.session() {
        session.put(host.ui_locale_key(), locale);
    }
    Ok(private(serde_json::to_value(snapshot).unwrap_or(Value::Null)))
}
