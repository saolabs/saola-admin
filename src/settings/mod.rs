pub mod http;
mod schema;
mod store;

pub use http::{MAX_BODY_BYTES, SettingsAuthorizer, mount_routes};
pub use schema::{
    FieldKind, FieldKindSchema, SettingsField, SettingsFieldSchema, SettingsGroup,
    SettingsGroupSchema, SettingsRegistry,
};
pub use store::{SettingsDocument, SettingsPatch, SettingsStore, create_settings_table};

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("Invalid settings schema: {0}")]
    InvalidSchema(String),
    #[error("Settings group already registered: {0}")]
    DuplicateGroup(String),
    #[error("Settings group not found: {0}")]
    UnknownGroup(String),
    #[error("Unsupported content locale: {0}")]
    UnsupportedLocale(String),
    #[error("Invalid settings patch at {0}")]
    InvalidPatch(String),
    #[error("Settings schema changed for {0}; migrate the document before editing")]
    SchemaVersion(String),
    #[error("Settings changed; reload before saving")]
    Conflict,
    #[error("Settings database operation failed: {0}")]
    Database(laravel::Error),
    #[error(transparent)]
    Document(#[from] serde_json::Error),
}

impl From<laravel::Error> for SettingsError {
    fn from(error: laravel::Error) -> Self {
        Self::Database(error)
    }
}
