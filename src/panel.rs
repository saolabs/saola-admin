//! Khung quản trị dùng chung (shell: menu, thương hiệu, tài khoản, ngôn ngữ) và trang Cài đặt, cùng hợp đồng JSON với
//! `Saola\Admin\Http\PanelData` của gói PHP. View `admin.pages.*` do theme của gói dựng (`resources/saola/admin`).
//!
//! Ranh giới: gói biết **hình dạng** của khung và trang; project cung cấp **nội dung** qua [`AdminHost`]
//! (người dùng, quyền, menu, nhóm Settings, ngôn ngữ, nơi render trang). Gói không import model hay module của project.
use std::future::Future;

use laravel::http::{IntoResponse, Redirect, Request, Response};
use serde_json::{Value, json};

use crate::manager::{Def, Fld, RowDetailCtx};
use crate::resource::Op;
use laravel::str::Uuid;
use serde_json::Map;
use std::collections::BTreeMap;
use crate::settings::{FieldKind, SettingsRegistry, SettingsStore};

/// Mục menu cấp một. `module` là đường dẫn mô-đun quyền (sau ngữ cảnh `admin`); người dùng thấy mục khi có quyền đọc mô-đun đó.
#[derive(Debug, Clone)]
pub struct MenuEntry {
    pub key: &'static str,
    pub title_key: &'static str,
    pub url: &'static str,
    pub icon: &'static str,
    pub module: &'static [&'static str],
}

/// Một nhóm Settings trong menu: nhóm cùng `category` gom thành một mục con của «Cài đặt».
#[derive(Debug, Clone)]
pub struct SettingsEntry {
    pub group: &'static str,
    pub category: &'static str,
    pub category_title_key: &'static str,
    pub module: &'static str,
}

/// Tài khoản đang đăng nhập hiển thị ở header.
#[derive(Debug, Clone, Default)]
pub struct Account {
    pub name: String,
    pub email: String,
    pub avatar: String,
    pub subtitle: String,
    /// Liên kết trong dropdown: `{ key, titleKey, url }`.
    pub links: Vec<Value>,
    pub logout_url: String,
}

/// Ngôn ngữ giao diện đang bật: `(mã, tên)` và mã mặc định.
#[derive(Debug, Clone, Default)]
pub struct Locales {
    pub default: String,
    pub list: Vec<(String, String)>,
}

/// Điểm nối giữa gói admin và project. Project hiện thực một lần và đăng ký vào container (`app.instance(host)`).
pub trait AdminHost: Clone + Send + Sync + 'static {
    type User: Send + Sync + 'static;

    /// Vào được khu quản trị (quyền `access`).
    fn can_access(&self, user: &Self::User) -> impl Future<Output = laravel::Result<bool>> + Send;
    /// Có quyền `op` trên mô-đun.
    fn can(&self, user: &Self::User, module: &[&str], op: Op) -> impl Future<Output = laravel::Result<bool>> + Send;
    fn menu(&self) -> Vec<MenuEntry>;
    fn settings_entries(&self) -> Vec<SettingsEntry>;
    fn account(&self, user: &Self::User) -> impl Future<Output = laravel::Result<Account>> + Send;
    fn locales(&self) -> impl Future<Output = laravel::Result<Locales>> + Send;
    /// Render view admin: HTML hoặc phong bì JSON tùy yêu cầu (project sở hữu tầng SSR/hydrate).
    fn render(&self, request: &Request, user: &Self::User, view: &str, title: &str, data: Value) -> impl Future<Output = laravel::Result<Response>> + Send;

    /// Danh tính người thao tác ghi vào lô xuất/nhập ngôn ngữ (ổn định theo người dùng, không lộ id thật).
    fn actor(&self, user: &Self::User) -> String;
    /// Ngôn ngữ gốc của từ điển (văn bản chuẩn để so khi nhập/xuất).
    fn source_locale(&self) -> &'static str {
        "vi"
    }
    /// Gọi sau khi xuất bản bản dịch: project làm nóng lại bộ nhớ đệm từ điển runtime.
    fn dictionary_changed(&self) -> impl Future<Output = laravel::Result<()>> + Send {
        async { Ok(()) }
    }
    /// Gọi khi mở trang ngôn ngữ mà DB chưa có ngôn ngữ nào: project nạp từ điển hạt giống (ví dụ `lang/*.json`).
    fn seed_languages(&self) -> impl Future<Output = laravel::Result<()>> + Send {
        async { Ok(()) }
    }
    // --- Màn danh sách/biểu mẫu (`manager`): dữ liệu của project, engine của gói ---

    /// Khai báo một tài nguyên quản trị theo `key` URL (`None` = 404).
    fn resource(&self, _key: &str) -> Option<Def> {
        None
    }
    /// Bản dịch một khóa `admin.*` (nhãn badge phía server); mặc định trả chính khóa.
    fn translate(&self, key: &str, _locale: &str) -> String {
        key.to_owned()
    }
    /// Tùy chọn động của trường có `source` (ví dụ danh sách vai trò, tên người dùng).
    fn field_options(&self, _field: &Fld) -> impl Future<Output = laravel::Result<Vec<Value>>> + Send {
        async { Ok(Vec::new()) }
    }
    /// Giá trị hiện có của một bản ghi theo khóa trường (trang sửa), ngoài các cột đã chọn ở `row`.
    fn record_values(&self, _def: &Def, _row: &Map<String, Value>, _id: Uuid) -> impl Future<Output = laravel::Result<Map<String, Value>>> + Send {
        async { Ok(Map::new()) }
    }
    /// Ma trận cho trường kiểu `matrix`; `selected` là các mã đang tích.
    fn field_matrix(&self, _selected: &Value, _locale: &str) -> impl Future<Output = laravel::Result<Value>> + Send {
        async { Ok(Value::Null) }
    }
    /// Hộp chi tiết theo dòng của danh sách (khóa = id dòng); mặc định không có.
    fn row_details(&self, _def: &Def, _ids: &[Uuid], _ctx: &RowDetailCtx) -> impl Future<Output = laravel::Result<BTreeMap<String, Value>>> + Send {
        async { Ok(BTreeMap::new()) }
    }
    /// Ghi thật một bản ghi (tạo khi `id` là `None`) và trả id. Gói đã kiểm quyền, `requestId` và `revision`.
    fn save_record(&self, _def: &Def, _user: &Self::User, _id: Option<Uuid>, _values: &Map<String, Value>) -> impl Future<Output = laravel::Result<Uuid>> + Send {
        async { Err(laravel::abort(404)) }
    }
    /// Xóa hẳn một bản ghi của tài nguyên có `Def::hard_delete`.
    fn remove_record(&self, _def: &Def, _id: Uuid) -> impl Future<Output = laravel::Result<()>> + Send {
        async { Err(laravel::abort(404)) }
    }

    /// Khóa phiên lưu ngôn ngữ giao diện người dùng đã chọn.
    fn ui_locale_key(&self) -> &'static str {
        "saola.ui_locale"
    }
    /// Tiền tố URL của khu quản trị.
    fn prefix(&self) -> &'static str {
        "/admin"
    }
    /// URL công khai của một tệp media (route `content` do project đăng ký).
    fn media_url(&self, id: &str) -> String {
        format!("/saola/media/{id}")
    }
    /// Dữ liệu media picker cho trang Settings (`null` nếu không có thư viện media).
    fn media_editor(&self, _user: &Self::User, _token: &str) -> impl Future<Output = laravel::Result<Value>> + Send {
        async { Ok(Value::Null) }
    }
    /// Nhãn hiển thị của một lựa chọn trong trường `select` của Settings (mặc định: chính giá trị).
    fn option_label(&self, _field: &str, _value: &str) -> Option<String> {
        None
    }
    /// URL gửi thử của nhóm Settings (ví dụ email), nếu có.
    fn test_endpoint(&self, _group: &str) -> Option<String> {
        None
    }
}

/// Nét vẽ biểu tượng menu (bộ nhỏ của `NavigationIcons`). Tên lạ rơi về thư mục.
pub fn icon_path(name: &str) -> &'static str {
    match name {
        "dashboard" => "M3 3h7v7H3z M14 3h7v7h-7z M3 14h7v7H3z M14 14h7v7h-7z",
        "users" => "M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2 M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8 M17 4a4 4 0 0 1 0 8 M22 21v-2a4 4 0 0 0-3-3.9",
        "media" => "M3 3h18v18H3z M3 16l5-5 5 5 3-3 5 5 M15 7h.01",
        "language" => "M3 5h12 M9 3v2 M6 5c0 6 3 9 8 11 M12 5c0 6-3 9-8 11 M14 21l4-10 4 10 M16 17h4",
        "settings" => "M9 3h6l1 3 3 1 2 5-2 5-3 1-1 3H9l-1-3-3-1-2-5 2-5 3-1z M12 8a4 4 0 1 0 0 8 4 4 0 0 0 0-8",
        "list" => "M8 6h13 M8 12h13 M8 18h13 M3 6h.01 M3 12h.01 M3 18h.01",
        "file-text" => "M6 3h9l4 4v14H6z M14 3v5h5 M9 13h6 M9 17h6",
        "mail" => "M3 5h18v14H3zM3 6l9 7 9-7",
        "message-circle" => "M21 12a8 8 0 0 1-11.6 7.1L4 20l1-4.6A8 8 0 1 1 21 12z",
        "flag" => "M5 21V4 M5 4h12l-2 4 2 4H5",
        "star" => "M12 3l2.7 5.6 6.1.9-4.4 4.3 1 6.1L12 17l-5.4 2.9 1-6.1L3.2 9.5l6.1-.9z",
        "shield" => "M12 3l8 3v6c0 5-3.5 8-8 9-4.5-1-8-4-8-9V6z",
        _ => "M3 7V5h6l2 2h10v13H3z",
    }
}

/// Lớp biểu tượng Remix cho theme Material. Chấp nhận thẳng `ri-*`; tên lạ rơi về thư mục.
pub fn icon_class(name: &str) -> String {
    let valid = name.strip_prefix("ri-").is_some_and(|r| (2..=40).contains(&r.len()) && r.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'));
    if valid {
        return name.to_owned();
    }
    match name {
        "dashboard" => "ri-dashboard-2-line",
        "users" => "ri-group-line",
        "media" => "ri-image-line",
        "language" => "ri-global-line",
        "settings" => "ri-settings-3-line",
        "list" => "ri-list-check",
        "file-text" => "ri-file-text-line",
        "mail" => "ri-mail-line",
        "message-circle" => "ri-chat-3-line",
        "flag" => "ri-flag-line",
        "star" => "ri-star-line",
        "shield" => "ri-shield-user-line",
        _ => "ri-folder-line",
    }
    .to_owned()
}

fn forbidden() -> laravel::Error {
    laravel::abort(403)
}

/// Có quyền vào khu quản trị và quyền `op` trên mô-đun (bỏ trống mô-đun = chỉ cần vào được); không thì 403.
pub async fn ensure<H: AdminHost>(host: &H, user: &H::User, module: &[&str], op: Op) -> laravel::Result<()> {
    if host.can_access(user).await? && (module.is_empty() || host.can(user, module, op).await?) {
        Ok(())
    } else {
        Err(forbidden())
    }
}

async fn navigation<H: AdminHost>(host: &H, user: &H::User, current: &str) -> laravel::Result<Vec<Value>> {
    let mut items: Vec<Value> = Vec::new();
    for e in host.menu() {
        if host.can(user, e.module, Op::Read).await? {
            items.push(json!({ "key": e.key, "titleKey": e.title_key, "url": e.url, "iconPath": icon_path(e.icon), "iconClass": icon_class(e.icon), "children": [] }));
        }
    }
    // Cài đặt: một mục cha, con theo danh mục (mỗi danh mục trỏ tới nhóm đầu tiên của nó).
    let (mut children, mut seen): (Vec<Value>, Vec<&str>) = (Vec::new(), Vec::new());
    for e in host.settings_entries() {
        if seen.contains(&e.category) || !host.can(user, &[e.module], Op::Read).await? {
            continue;
        }
        seen.push(e.category);
        children.push(json!({ "key": format!("settings.{}", e.category), "titleKey": e.category_title_key, "url": format!("{}/settings/{}", host.prefix(), e.group), "active": false }));
    }
    if let Some(first) = children.first() {
        items.push(json!({ "key": "settings", "titleKey": "admin.settings.title", "url": first["url"], "iconPath": icon_path("settings"), "iconClass": icon_class("settings"), "children": children }));
    }
    for item in &mut items {
        let key = item["key"].as_str().unwrap_or_default().to_owned();
        let kids: Vec<Value> = item["children"].as_array().cloned().unwrap_or_default().into_iter().map(|mut c| {
            c["active"] = json!(c["key"].as_str() == Some(current));
            c
        }).collect();
        let active = key == current || (key == "settings" && current.starts_with("settings."));
        item["children"] = json!(kids);
        item["active"] = json!(active);
        item["open"] = json!(active);
    }
    Ok(items)
}

/// Thương hiệu từ Settings: tên website (`general.website_name`, mặc định tên ứng dụng), logo tối → logo, favicon khi thu gọn.
async fn branding() -> (String, String, String) {
    let mut brand = String::new();
    let (mut logo, mut favicon) = (String::new(), String::new());
    if let (Ok(registry), Ok(store)) = (laravel::resolve::<SettingsRegistry>().await, laravel::resolve::<SettingsStore>().await) {
        let read = |group: &'static str| {
            let (registry, store) = (registry.clone(), store.clone());
            async move {
                let g = registry.get(group).ok()?;
                store.values(g, None, true).await.ok()
            }
        };
        if let Some(v) = read("general").await {
            brand = v.get("website_name").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
        }
        if let Some(v) = read("branding").await {
            let url = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
            logo = [url("logo_dark_url"), url("logo_url")].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
            favicon = url("favicon_url");
        }
    }
    if brand.is_empty() {
        brand = laravel::config().app.name.clone();
    }
    let compact = [logo.clone(), favicon].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
    (brand, logo, compact)
}

fn initials(name: &str) -> String {
    let parts: Vec<&str> = name.split_whitespace().collect();
    let first = |s: &str| s.chars().take(1).collect::<String>();
    match parts.as_slice() {
        [] => "U".to_owned(),
        [only] => first(only).to_uppercase(),
        [a, .., z] => format!("{}{}", first(a), first(z)).to_uppercase(),
    }
}

/// Khung chung của mọi trang: `current` là khóa menu đang mở (`users`, `settings.general`…).
pub async fn shell<H: AdminHost>(host: &H, user: &H::User, current: &str, session_token: &str) -> laravel::Result<Value> {
    let (brand, logo, compact) = branding().await;
    let account = host.account(user).await?;
    let mut locales = host.locales().await?;
    if locales.list.is_empty() {
        locales.list.push(("vi".into(), "Tiếng Việt".into()));
    }
    if locales.default.is_empty() {
        locales.default = "vi".into();
    }
    let prefix = host.prefix();
    Ok(json!({
        "brand": brand,
        "branding": { "logoUrl": logo, "compactLogoUrl": compact, "showBrandText": true, "initials": brand.chars().take(1).collect::<String>().to_uppercase() },
        "currentPage": current,
        "navigation": navigation(host, user, current).await?,
        "locales": locales.list.iter().map(|(code, name)| json!({ "code": code, "name": name })).collect::<Vec<_>>(),
        "uiLocale": locales.default,
        "dictionaryPattern": format!("{prefix}/_dictionary/_locale_"),
        "account": {
            "name": account.name, "email": account.email, "subtitle": account.subtitle, "avatar": account.avatar, "initials": initials(&account.name),
            "links": account.links, "logoutUrl": account.logout_url, "logoutMethod": "POST", "csrfToken": session_token,
        },
    }))
}

/// Ngôn ngữ giao diện người dùng đã chọn ở phiên (nếu thuộc `allowed`), không thì `default`.
pub fn ui_locale<H: AdminHost>(host: &H, request: &Request, allowed: &[&str], default: &str) -> String {
    request.session().ok().and_then(|s| s.get::<String>(host.ui_locale_key())).filter(|l| allowed.contains(&l.as_str())).unwrap_or_else(|| default.to_owned())
}

/// Dựng một trang quản trị: khung + dữ liệu riêng của trang, view `admin.pages.<page_view>`.
pub async fn page<H: AdminHost>(host: &H, request: &Request, user: &H::User, current: &str, page_view: &str, title_key: &str, data: Value) -> laravel::Result<Response> {
    if !host.can_access(user).await? {
        return Err(forbidden());
    }
    let token = request.session().ok().map(|s| s.token()).unwrap_or_default();
    let mut merged = shell(host, user, current, &token).await?;
    // Ngôn ngữ giao diện đã chọn ở phiên, chỉ nhận nếu còn bật.
    if let Some(chosen) = request.session().ok().and_then(|s| s.get::<String>(host.ui_locale_key()))
        && merged["locales"].as_array().is_some_and(|l| l.iter().any(|x| x["code"] == chosen.as_str()))
    {
        merged["uiLocale"] = json!(chosen);
    }
    if let (Value::Object(m), Value::Object(extra)) = (&mut merged, data) {
        m.extend(extra);
    }
    merged["page"] = json!({ "titleKey": title_key });
    let title = merged["brand"].as_str().unwrap_or("Admin").to_owned();
    host.render(request, user, &format!("admin.pages.{page_view}"), &title, merged).await
}

/// `GET {prefix}`: chuyển tới mục menu đầu tiên người dùng được đọc.
pub async fn home<H: AdminHost>(host: &H, user: &H::User) -> laravel::Result<Response> {
    if !host.can_access(user).await? {
        return Err(forbidden());
    }
    for e in host.menu() {
        if host.can(user, e.module, Op::Read).await? {
            return Ok(Redirect::to(e.url).into_response());
        }
    }
    Err(forbidden())
}

#[laravel::query]
pub struct SettingsQuery {
    #[default]
    pub content_locale: String,
}

/// `GET {prefix}/settings/{group}`: trang Settings dựng `editor` cho component settings-form; đọc/ghi qua `{prefix}/settings/{group}/_api`.
pub async fn settings_show<H: AdminHost>(host: &H, user: &H::User, group: &str, query: &SettingsQuery, request: &Request) -> laravel::Result<Response> {
    let Some(entry) = host.settings_entries().into_iter().find(|e| e.group == group) else { return Err(laravel::abort(404)) };
    ensure(host, user, &[entry.module], Op::Read).await?;
    let registry = laravel::resolve::<SettingsRegistry>().await?;
    let store = laravel::resolve::<SettingsStore>().await?;
    let g = registry.get(group).map_err(|_| laravel::abort(404))?;
    let doc = store.read(g).await.map_err(|e| laravel::Error::msg(e.to_string()))?;
    let localized_group = g.has_localized_fields();
    let locale = if !localized_group { String::new() } else if doc.content_locales.contains(&query.content_locale) { query.content_locale.clone() } else { doc.default_locale.clone() };
    let mut fields = Vec::new();
    for (name, field) in g.ordered_fields() {
        let (kind, max_length, min, max, options) = match &field.kind {
            FieldKind::Text { max_length } => ("text", *max_length as i64, Value::from(""), Value::from(""), vec![]),
            FieldKind::Secret { max_length } => ("secret", *max_length as i64, Value::from(""), Value::from(""), vec![]),
            FieldKind::Boolean => ("boolean", 2048, Value::from(""), Value::from(""), vec![]),
            FieldKind::Integer { min, max } => ("integer", 2048, json!(min), json!(max), vec![]),
            FieldKind::Select { options } => ("select", 2048, Value::from(""), Value::from(""), options.clone()),
        };
        let values = if field.localized { doc.localized.get(&locale) } else { Some(&doc.values) };
        let present = values.is_some_and(|v| v.contains_key(name));
        let fallback = if field.localized && field.locale_fallback { doc.localized.get(&doc.default_locale).and_then(|v| v.get(name)).cloned().unwrap_or(field.default.clone()) } else { field.default.clone() };
        let inherited = if !present && field.localized && kind == "text" { fallback.as_str().unwrap_or_default().to_owned() } else { String::new() };
        let value = if present { values.and_then(|v| v.get(name)).cloned().unwrap_or(Value::Null) } else if !inherited.is_empty() { json!("") } else { fallback };
        let is_media = name.ends_with("_url") && ["logo", "favicon", "image", "icon"].iter().any(|k| name.contains(k));
        // Khóa của nhóm `pwa` trùng tên chung (`name`, `enabled`…): nhãn đặt tiền tố như gói PHP.
        let label = if group == "pwa" { format!("admin.settings.fields.pwa_{name}") } else { format!("admin.settings.fields.{name}") };
        fields.push(json!({
            "key": name, "labelKey": label, "placeholderKey": "", "type": kind, "localized": field.localized, "value": value, "inherited": inherited, "present": present,
            "media": is_media, "options": options.iter().map(|o| json!({ "value": o, "label": host.option_label(name, o).unwrap_or_else(|| o.clone()) })).collect::<Vec<_>>(), "maxLength": max_length, "min": min, "max": max,
        }));
    }
    let prefix = host.prefix();
    let mut groups = Vec::new();
    for e in host.settings_entries() {
        if host.can(user, &[e.module], Op::Read).await? {
            groups.push(json!({ "key": e.group, "category": e.category, "titleKey": format!("admin.settings.group.{}", e.group), "categoryTitleKey": e.category_title_key, "url": format!("{prefix}/settings/{}", e.group) }));
        }
    }
    let tabs: Vec<Value> = groups.iter().filter(|x| x["category"] == entry.category).cloned().collect();
    let mut categories: Vec<Value> = Vec::new();
    for x in &groups {
        let cat = x["category"].clone();
        match categories.iter_mut().find(|c| c["key"] == cat) {
            Some(c) => c["groups"].as_array_mut().expect("list").push(x.clone()),
            None => categories.push(json!({ "key": cat, "titleKey": x["categoryTitleKey"], "groups": [x] })),
        }
    }
    let token = request.session().ok().map(|s| s.token()).unwrap_or_default();
    let media_editor = if host.can(user, &["media"], Op::Read).await? { host.media_editor(user, &token).await? } else { Value::Null };
    let editor = json!({
        "categories": categories, "localizedGroup": localized_group, "category": entry.category, "tabs": tabs, "titleKey": format!("admin.settings.group.{group}"), "groups": groups, "group": group,
        "document": doc, "fields": fields, "contentLocale": locale, "canUpdate": host.can(user, &[entry.module], Op::Update).await?, "csrfToken": token,
        "endpoint": format!("{prefix}/settings/{group}/_api"), "mailTestEndpoint": host.test_endpoint(group).map_or(Value::Null, Value::from), "mediaEditor": media_editor,
    });
    page(host, request, user, &format!("settings.{}", entry.category), "settings", &format!("admin.settings.group.{group}"), json!({ "editor": editor })).await
}
