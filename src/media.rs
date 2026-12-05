//! Thư viện media của khu quản trị theo hợp đồng `Saola\Admin\Http\MediaController`: danh tính + metadata ở bảng `saola_media`,
//! byte ở disk `local`, không nhận đường dẫn/disk từ client; sửa/xóa mềm có `revision` (lệch → 409).
//! Quyền (mô-đun `media`), URL và nơi render do project cung cấp qua [`AdminHost`]; bảng `saola_media` do migration của project tạo.
use laravel::db::{self, col, values};
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode};
use laravel::validation::InvalidInput;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::panel::{self, AdminHost, ensure};
use crate::resource::{DynRow, Op};

const MAX_BYTES: usize = 20 * 1024 * 1024;
const MAX_PIXELS: u64 = 40_000_000;
const PER_PAGE: u64 = 24;
const SCOPE: &str = "global";
/// MIME → phần mở rộng hợp lệ (đầu tiên là phần lưu); không nhận SVG/HTML/tệp nén.
const TYPES: [(&str, &[&str]); 13] = [
    ("image/jpeg", &["jpg", "jpeg"]), ("image/png", &["png"]), ("image/gif", &["gif"]), ("image/webp", &["webp"]),
    ("image/x-icon", &["ico"]), ("image/vnd.microsoft.icon", &["ico"]), ("application/pdf", &["pdf"]),
    ("audio/mpeg", &["mp3"]), ("audio/ogg", &["ogg"]), ("audio/wav", &["wav"]), ("audio/x-wav", &["wav"]),
    ("video/mp4", &["mp4"]), ("video/webm", &["webm"]),
];

fn fail(field: &str, message: &str) -> laravel::Error {
    InvalidInput::new().with(field, message).into()
}

fn uuid() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("OS CSPRNG");
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex::encode(b);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

fn is_uuid(s: &str) -> bool {
    s.len() == 36 && s.chars().enumerate().all(|(i, c)| if [8, 13, 18, 23].contains(&i) { c == '-' } else { c.is_ascii_hexdigit() })
}

async fn allow<H: AdminHost>(host: &H, user: &H::User, op: Op) -> laravel::Result<()> {
    ensure(host, user, &["media"], op).await
}

fn project<H: AdminHost>(host: &H, m: &Map<String, Value>) -> Value {
    let get = |k: &str| m.get(k).cloned().unwrap_or(Value::Null);
    let size = get("size").as_i64().unwrap_or(0);
    let id = get("id");
    json!({
        "id": id, "title": get("title"), "alt": get("alt"), "caption": get("caption"), "filename": get("original_name"), "mime": get("mime"), "kind": get("kind"),
        "size": size, "sizeLabel": format!("{} KB", (size + 1023) / 1024), "width": get("width"), "height": get("height"),
        "revision": get("revision"), "trashed": !get("deleted_at").is_null(), "createdAt": get("created_at"),
        "url": host.media_url(id.as_str().unwrap_or_default()),
    })
}

async fn row(id: &str) -> laravel::Result<Map<String, Value>> {
    if !is_uuid(id) {
        return Err(laravel::abort(404));
    }
    Ok(db::table("saola_media").filter(col("scope_key").eq(SCOPE) & col("id").eq(id)).first::<DynRow>().await?.ok_or_else(|| laravel::abort(404))?.0)
}

#[laravel::query]
pub struct MediaQuery {
    #[default]
    pub q: String,
    #[default = 1]
    pub page: u64,
    #[default]
    pub kind: String,
    #[default]
    pub status: String,
}

async fn listing<H: AdminHost>(host: &H, q: &MediaQuery) -> laravel::Result<Value> {
    let mut b = db::table("saola_media").filter(col("scope_key").eq(SCOPE));
    b = b.filter(if q.status == "trash" { col("deleted_at").is_not_null() } else { col("deleted_at").is_null() });
    if matches!(q.kind.as_str(), "image" | "video" | "audio" | "document") {
        b = b.filter(col("kind").eq(q.kind.as_str()));
    }
    let term = q.q.trim().chars().take(100).collect::<String>();
    if !term.is_empty() {
        b = b.filter(col("title").contains(term.as_str()) | col("original_name").contains(term.as_str()));
    }
    let page = b.order_by(col("created_at").desc()).order_by(col("id").desc()).paginate::<DynRow>(PER_PAGE).page(q.page.clamp(1, 100_000)).await?;
    let total = page.total();
    let items: Vec<Value> = page.items().iter().map(|r| project(host, &r.0)).collect();
    Ok(json!({ "items": items, "total": total, "page": q.page.max(1), "perPage": PER_PAGE }))
}

/// `mediaEditor` cho trang media và bộ chọn ảnh trong biểu mẫu.
pub async fn editor<H: AdminHost>(host: &H, user: &H::User, token: &str, with_initial: bool) -> laravel::Result<Value> {
    let mut permissions = Map::new();
    for (name, op) in [("view", Op::Read), ("upload", Op::Create), ("update", Op::Update), ("delete", Op::Delete)] {
        permissions.insert(name.into(), json!(host.can(user, &["media"], op).await?));
    }
    let initial = if with_initial { listing(host, &MediaQuery { q: String::new(), page: 1, kind: "all".into(), status: "active".into() }).await? } else { json!({ "items": [], "total": 0, "page": 1, "perPage": PER_PAGE }) };
    let accept: Vec<&str> = TYPES.iter().map(|(m, _)| *m).collect();
    Ok(json!({ "endpoint": format!("{}/_api/media", host.prefix()), "csrfToken": token, "permissions": permissions, "initial": initial, "maxBytes": MAX_BYTES, "accept": accept.join(",") }))
}

/// `GET {prefix}/media`: trang thư viện media.
pub async fn page<H: AdminHost>(host: &H, request: &Request, user: &H::User) -> laravel::Result<Response> {
    allow(host, user, Op::Read).await?;
    let token = request.session().ok().map(|s| s.token()).unwrap_or_default();
    let editor = editor(host, user, &token, true).await?;
    panel::page(host, request, user, "media", "media", "admin.media.title", json!({ "mediaEditor": editor })).await
}

/// `GET {prefix}/_api/media`.
pub async fn index<H: AdminHost>(host: &H, user: &H::User, q: &MediaQuery) -> laravel::Result<Response> {
    allow(host, user, Op::Read).await?;
    Ok(Json(json!({ "data": listing(host, q).await? })).into_response().with_header("cache-control", "private, no-store"))
}

#[laravel::input]
#[serde(default)]
#[validate(anyone)]
#[derive(Default)]
pub struct UploadInput {
    pub file: Option<laravel::http::UploadedFile>,
}

/// `POST {prefix}/_api/media`.
pub async fn upload<H: AdminHost>(host: &H, user: &H::User, input: UploadInput) -> laravel::Result<Response> {
    allow(host, user, Op::Create).await?;
    let file = input.file.filter(|f| f.size() > 0).ok_or_else(|| fail("file", "Chọn một tệp."))?;
    let name_raw = file.client_name().to_owned();
    let bytes = file.bytes().await?;
    if bytes.is_empty() || bytes.len() > MAX_BYTES {
        return Err(fail("file", "Tệp trống hoặc quá lớn."));
    }
    // loại tệp theo chữ ký nhị phân, không tin tên/Content-Type do client gửi
    let sniffed = sniff(&bytes).ok_or_else(|| fail("file", "Loại tệp không được hỗ trợ."))?;
    let ext = name_raw.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    let exts = TYPES.iter().find(|(m, _)| *m == sniffed).map(|(_, e)| *e).unwrap_or(&[]);
    if !exts.contains(&ext.as_str()) {
        return Err(fail("file", "Phần mở rộng không khớp nội dung tệp."));
    }
    let (mut width, mut height) = (None, None);
    if sniffed.starts_with("image/") && !sniffed.contains("icon") {
        let (w, h) = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format().ok().and_then(|r| r.into_dimensions().ok()).ok_or_else(|| fail("file", "Ảnh không hợp lệ."))?;
        if u64::from(w) * u64::from(h) > MAX_PIXELS {
            return Err(fail("file", "Ảnh quá lớn."));
        }
        (width, height) = (Some(w as i32), Some(h as i32));
    }
    let kind = match sniffed.split('/').next() { Some("image") => "image", Some("video") => "video", Some("audio") => "audio", _ => "document" };
    let id = uuid();
    let now = laravel::now();
    let path = format!("saola/admin/media/{}/{id}.{}", now.to_string().get(..7).unwrap_or("0000-00").replace('-', "/"), exts[0]);
    let name: String = name_raw.rsplit(['/', '\\']).next().unwrap_or("file").chars().filter(|c| !c.is_control()).take(200).collect();
    let title = name.rsplit_once('.').map(|(s, _)| s.to_owned()).filter(|s| !s.is_empty()).unwrap_or_else(|| name.clone());
    laravel::storage::disk("local")?.put(&path, bytes.clone()).await?;
    let size = bytes.len() as i64;
    let inserted = db::table("saola_media")
        .insert(values! { id: id.as_str(), scope_key: SCOPE, disk: "local", path: path.as_str(), original_name: name.as_str(), title: title.as_str(), alt: "", caption: "", mime: sniffed, kind: kind, size: size, width: width, height: height, revision: 1, created_at: &now, updated_at: &now })
        .await;
    if let Err(e) = inserted {
        let _ = laravel::storage::disk("local")?.delete(&path).await;
        return Err(e);
    }
    Ok((StatusCode::CREATED, Json(json!({ "item": project(host, &row(&id).await?) }))).into_response())
}

fn sniff(b: &[u8]) -> Option<&'static str> {
    Some(match b {
        [0xFF, 0xD8, 0xFF, ..] => "image/jpeg",
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        [0, 0, 1, 0, ..] => "image/x-icon",
        [b'%', b'P', b'D', b'F', ..] => "application/pdf",
        [b'I', b'D', b'3', ..] | [0xFF, 0xFB | 0xF3 | 0xF2, ..] => "audio/mpeg",
        [b'O', b'g', b'g', b'S', ..] => "audio/ogg",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'A', b'V', b'E', ..] => "audio/wav",
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => "video/mp4",
        [0x1A, 0x45, 0xDF, 0xA3, ..] => "video/webm",
        _ => return None,
    })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeBody {
    revision: i64,
    changes: Map<String, Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StateBody {
    revision: i64,
}

fn body<T: serde::de::DeserializeOwned>(request: &Request) -> laravel::Result<T> {
    let bytes = request.content().filter(|b| b.len() <= 16_384).ok_or_else(|| fail("body", "Cần thân JSON."))?;
    let parsed: T = serde_json::from_slice(bytes).map_err(|_| fail("body", "Thân JSON không hợp lệ."))?;
    Ok(parsed)
}

/// `GET|PUT {prefix}/_api/media/{id}`.
pub async fn item<H: AdminHost>(host: &H, user: &H::User, id: &str, request: &Request) -> laravel::Result<Response> {
    allow(host, user, Op::Read).await?;
    let id = id.to_owned();
    if request.method().as_str() == "GET" {
        return Ok(Json(json!({ "item": project(host, &row(&id).await?) })).into_response());
    }
    allow(host, user, Op::Update).await?;
    let body: ChangeBody = body(request)?;
    let current = row(&id).await?;
    if !current["deleted_at"].is_null() || current["revision"].as_i64() != Some(body.revision) {
        return Err(laravel::abort_with(409, "Resource conflict."));
    }
    if body.changes.is_empty() || body.changes.keys().any(|k| !matches!(k.as_str(), "title" | "alt" | "caption")) {
        return Err(fail("metadata", "Chỉ sửa được tiêu đề, văn bản thay thế, chú thích."));
    }
    let now = laravel::now();
    let update = db::table("saola_media").filter(col("id").eq(id.as_str()) & col("revision").eq(body.revision));
    let text = |k: &str, max: usize| -> laravel::Result<Option<String>> {
        match body.changes.get(k) {
            None => Ok(None),
            Some(Value::String(s)) if s.chars().count() <= max && !(k == "title" && s.trim().is_empty()) => Ok(Some(s.clone())),
            Some(_) => Err(fail(k, "Giá trị không hợp lệ.")),
        }
    };
    let (title, alt, caption) = (text("title", 200)?, text("alt", 200)?, text("caption", 2000)?);
    let mut set = values! { revision: body.revision + 1, updated_at: &now };
    if let Some(v) = &title { set = set.set("title", v.as_str()); }
    if let Some(v) = &alt { set = set.set("alt", v.as_str()); }
    if let Some(v) = &caption { set = set.set("caption", v.as_str()); }
    if update.update(set).await? != 1 {
        return Err(laravel::abort_with(409, "Resource conflict."));
    }
    Ok(Json(json!({ "item": project(host, &row(&id).await?) })).into_response())
}

/// `POST {prefix}/_api/media/{id}/{trash|restore}`.
pub async fn state<H: AdminHost>(host: &H, user: &H::User, id: &str, operation: &str, request: &Request) -> laravel::Result<Response> {
    allow(host, user, Op::Delete).await?;
    let id = id.to_owned();
    let restore = match operation { "restore" => true, "trash" => false, _ => return Err(laravel::abort(404)) };
    let body: StateBody = body(request)?;
    let current = row(&id).await?;
    if current["deleted_at"].is_null() == restore || current["revision"].as_i64() != Some(body.revision) {
        return Err(laravel::abort_with(409, "Resource conflict."));
    }
    let now = laravel::now();
    let t = db::table("saola_media").filter(col("id").eq(id.as_str()) & col("revision").eq(body.revision));
    let n = if restore {
        t.update(values! { deleted_at: None::<laravel::time::Timestamp>, revision: body.revision + 1, updated_at: &now }).await?
    } else {
        t.update(values! { deleted_at: &now, revision: body.revision + 1, updated_at: &now }).await?
    };
    if n != 1 {
        return Err(laravel::abort_with(409, "Resource conflict."));
    }
    Ok(Json(json!({ "item": project(host, &row(&id).await?) })).into_response())
}

/// Tệp công khai của website: thùng rác chỉ ẩn khỏi bộ chọn, liên kết cũ vẫn dùng được.
pub async fn content(id: &str) -> laravel::Result<Response> {
    let id = id.to_owned();
    let m = row(&id).await?;
    let mime = m["mime"].as_str().unwrap_or_default().to_owned();
    if !TYPES.iter().any(|(t, _)| *t == mime) {
        return Err(laravel::abort(404));
    }
    let bytes = laravel::storage::disk(m["disk"].as_str().unwrap_or("local"))?.get(m["path"].as_str().unwrap_or_default()).await.map_err(|_| laravel::abort(404))?;
    let inline = m["kind"] == "image";
    Ok((StatusCode::OK, bytes)
        .into_response()
        .with_header("content-type", &mime)
        .with_header("x-content-type-options", "nosniff")
        .with_header("content-disposition", format!("{}; filename=\"{id}\"", if inline { "inline" } else { "attachment" }))
        .with_header("cache-control", "public, max-age=86400")
        .with_header("content-security-policy", "default-src 'none'; sandbox"))
}
