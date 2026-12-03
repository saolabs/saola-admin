use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use laravel::auth::Authenticatable;
use laravel::http::middleware::LimitBody;
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode};
use laravel::routing::{Params, Router};
use laravel::validation::InvalidInput;
use serde::{Deserialize, Serialize};

use super::{
    SettingsDocument, SettingsError, SettingsGroupSchema, SettingsPatch, SettingsRegistry,
    SettingsStore,
};

/// Maximum JSON payload size for `PUT /settings/{group}` (64 KiB, matching PHP `SettingsController`).
pub const MAX_BODY_BYTES: usize = 65_536;

type AuthCheckFn<U> = Arc<
    dyn Fn(&U, &str) -> Pin<Box<dyn Future<Output = laravel::Result<bool>> + Send>> + Send + Sync,
>;

/// Per-group authorization hook registered in the container for settings HTTP endpoints.
///
/// Defaults to fail-closed (`deny_all`) when no `SettingsAuthorizer<U>` instance is registered.
pub struct SettingsAuthorizer<U: 'static> {
    can_read: AuthCheckFn<U>,
    can_update: AuthCheckFn<U>,
}

impl<U: 'static> Clone for SettingsAuthorizer<U> {
    fn clone(&self) -> Self {
        Self {
            can_read: Arc::clone(&self.can_read),
            can_update: Arc::clone(&self.can_update),
        }
    }
}

impl<U: 'static> std::fmt::Debug for SettingsAuthorizer<U> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SettingsAuthorizer").finish_non_exhaustive()
    }
}

impl<U: 'static> SettingsAuthorizer<U> {
    pub fn new<R, RFut, W, WFut>(can_read: R, can_update: W) -> Self
    where
        R: Fn(&U, &str) -> RFut + Send + Sync + 'static,
        RFut: Future<Output = laravel::Result<bool>> + Send + 'static,
        W: Fn(&U, &str) -> WFut + Send + Sync + 'static,
        WFut: Future<Output = laravel::Result<bool>> + Send + 'static,
    {
        Self {
            can_read: Arc::new(move |user, group| Box::pin(can_read(user, group))),
            can_update: Arc::new(move |user, group| Box::pin(can_update(user, group))),
        }
    }

    pub fn deny_all() -> Self {
        Self {
            can_read: Arc::new(|_, _| Box::pin(async { Ok(false) })),
            can_update: Arc::new(|_, _| Box::pin(async { Ok(false) })),
        }
    }

    pub async fn can_read(&self, user: &U, group: &str) -> laravel::Result<bool> {
        (self.can_read)(user, group).await
    }

    pub async fn can_update(&self, user: &U, group: &str) -> laravel::Result<bool> {
        (self.can_update)(user, group).await
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateSettingsBody {
    pub revision: i64,
    pub patch: SettingsPatch,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsGroupSummary {
    pub group: String,
    pub schema_version: i32,
    pub localized: bool,
    pub can_update: bool,
    pub schema: SettingsGroupSchema,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SettingsPayload {
    data: SettingsDocument,
    schema: SettingsGroupSchema,
    can_update: bool,
}

#[derive(Debug, Serialize)]
struct SettingsListPayload {
    data: Vec<SettingsGroupSummary>,
}

/// Lists settings groups readable by the authenticated user.
pub async fn index<U: Authenticatable>(request: Request) -> laravel::Result<Response> {
    let user = require_user::<U>(&request).await?;
    let registry = laravel::resolve::<SettingsRegistry>().await?;
    let authorizer = resolve_authorizer::<U>().await;

    let mut groups = Vec::new();
    for group in registry.groups() {
        if !authorizer.can_read(&user, group.key()).await? {
            continue;
        }
        let can_update = authorizer.can_update(&user, group.key()).await?;
        groups.push(SettingsGroupSummary {
            group: group.key().to_owned(),
            schema_version: group.version(),
            localized: group.has_localized_fields(),
            can_update,
            schema: group.schema(),
        });
    }

    Ok(private_json(SettingsListPayload { data: groups }))
}

/// Returns the current document, schema, and `canUpdate` flag for one settings group.
pub async fn show<U: Authenticatable>(
    Params(group_key): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let user = require_user::<U>(&request).await?;
    let registry = laravel::resolve::<SettingsRegistry>().await?;
    let store = laravel::resolve::<SettingsStore>().await?;
    let authorizer = resolve_authorizer::<U>().await;

    let group = registry.get(&group_key).map_err(map_settings_error)?;
    if !authorizer.can_read(&user, group.key()).await? {
        return Err(laravel::abort_with(403, "This action is unauthorized."));
    }

    let doc = store.read(group).await.map_err(map_settings_error)?;
    let can_update = authorizer.can_update(&user, group.key()).await?;

    Ok(private_json(SettingsPayload {
        data: doc,
        schema: group.schema(),
        can_update,
    }))
}

/// Applies an optimistic-locking patch to one settings group using the raw JSON body so
/// intentional empty strings (`""`) are preserved.
pub async fn update<U: Authenticatable>(
    Params(group_key): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let user = require_user::<U>(&request).await?;
    let registry = laravel::resolve::<SettingsRegistry>().await?;
    let store = laravel::resolve::<SettingsStore>().await?;
    let authorizer = resolve_authorizer::<U>().await;

    let group = registry.get(&group_key).map_err(map_settings_error)?;
    if !authorizer.can_read(&user, group.key()).await?
        || !authorizer.can_update(&user, group.key()).await?
    {
        return Err(laravel::abort_with(403, "This action is unauthorized."));
    }

    if !is_json_content_type(&request) {
        return Err(laravel::abort_with(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Expected a JSON request body.",
        ));
    }

    let bytes = request
        .content()
        .ok_or_else(|| InvalidInput::new().with("body", "Request body is required."))?;
    if bytes.len() > MAX_BODY_BYTES {
        return Err(laravel::abort_with(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Settings payload exceeds 64 KiB.",
        ));
    }

    let body: UpdateSettingsBody = serde_json::from_slice(bytes)
        .map_err(|err| InvalidInput::new().with("body", format!("Invalid settings JSON: {err}")))?;
    if body.revision < 0 {
        return Err(InvalidInput::new()
            .with("revision", "Revision must be a non-negative integer.")
            .into());
    }

    let doc = store
        .update(group, body.revision, body.patch)
        .await
        .map_err(map_settings_error)?;

    Ok(private_json(SettingsPayload {
        data: doc,
        schema: group.schema(),
        can_update: true,
    }))
}

/// Mounts `GET /settings`, `GET /settings/{group}`, and `PUT /settings/{group}` onto `router`.
pub fn mount_routes<U: Authenticatable>(router: &mut Router) {
    router.get("/settings", index::<U>);
    router.get("/settings/{group}", show::<U>);
    router
        .put("/settings/{group}", update::<U>)
        .middleware(LimitBody::bytes(MAX_BODY_BYTES));
}

async fn require_user<U: Authenticatable>(request: &Request) -> laravel::Result<U> {
    request
        .user::<U>()
        .await?
        .ok_or_else(|| laravel::abort_with(401, "Unauthenticated."))
}

async fn resolve_authorizer<U: 'static>() -> SettingsAuthorizer<U> {
    laravel::resolve::<SettingsAuthorizer<U>>()
        .await
        .map(|arc| (*arc).clone())
        .unwrap_or_else(|_| SettingsAuthorizer::deny_all())
}

fn is_json_content_type(request: &Request) -> bool {
    request.header("content-type").is_some_and(is_json_media_type)
}

fn is_json_media_type(raw: &str) -> bool {
    let media_type = raw.split(';').next().unwrap_or("").trim();
    let bytes = media_type.as_bytes();
    media_type.eq_ignore_ascii_case("application/json")
        || (bytes.len() > b"application/+json".len()
            && bytes[..12].eq_ignore_ascii_case(b"application/")
            && bytes[bytes.len() - 5..].eq_ignore_ascii_case(b"+json"))
}

#[cfg(test)]
mod tests {
    use super::is_json_media_type;

    #[test]
    fn json_media_type_accepts_structured_json_and_never_panics_on_utf8() {
        assert!(is_json_media_type("application/json"));
        assert!(is_json_media_type("APPLICATION/JSON; charset=utf-8"));
        assert!(is_json_media_type("application/vnd.saola+json; charset=utf-8"));
        assert!(is_json_media_type("application/việt+json"));
        assert!(!is_json_media_type("application/+json"));
        assert!(!is_json_media_type("text/việt-nam"));
        assert!(!is_json_media_type(""));
    }
}

fn private_json<T: Serialize>(payload: T) -> Response {
    Json(payload)
        .into_response()
        .with_header("cache-control", "private, no-store")
}

fn map_settings_error(err: SettingsError) -> laravel::Error {
    match err {
        SettingsError::UnknownGroup(_) => laravel::abort(404),
        SettingsError::Conflict => {
            laravel::abort_with(409, "Settings changed; reload before saving.")
        }
        SettingsError::SchemaVersion(group) => laravel::abort_with(
            409,
            format!("Settings schema changed for {group}; migrate the document before editing."),
        ),
        SettingsError::InvalidPatch(path) => {
            InvalidInput::new().with(path, "Invalid settings value.").into()
        }
        SettingsError::UnsupportedLocale(locale) => InvalidInput::new()
            .with(
                format!("localized.{locale}"),
                format!("Unsupported content locale: {locale}"),
            )
            .into(),
        SettingsError::Database(e) => e,
        other => laravel::Error::msg(other.to_string()),
    }
}
