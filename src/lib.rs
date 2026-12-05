pub mod language;
pub mod manager;
pub mod media;
pub mod panel;
pub mod resource;
pub mod settings;

use laravel::config::{Config, Env, Section};
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;

pub use settings::{
    FieldKind, FieldKindSchema, MAX_BODY_BYTES, SettingsAuthorizer, SettingsDocument,
    SettingsError, SettingsField, SettingsFieldSchema, SettingsGroup, SettingsGroupSchema,
    SettingsPatch, SettingsRegistry, SettingsStore, create_settings_table,
};

#[derive(Debug, Clone, Section)]
pub struct AdminSettingsConfig {
    #[env("SAOLA_SETTINGS_LOCALES", default = "vi,en")]
    pub locales: String,
    #[env("SAOLA_SETTINGS_DEFAULT_LOCALE", default = "vi")]
    pub default_locale: String,
}

impl AdminSettingsConfig {
    pub fn parsed_locales(&self) -> Vec<String> {
        self.locales
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

/// Service provider registering [`SettingsRegistry`] and [`SettingsStore`] in the container.
#[derive(Debug, Clone, Default)]
pub struct SettingsServiceProvider {
    registry: SettingsRegistry,
    store: Option<SettingsStore>,
}

impl SettingsServiceProvider {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_registry(mut self, registry: SettingsRegistry) -> Self {
        self.registry = registry;
        self
    }

    pub fn with_group(mut self, group: SettingsGroup) -> Result<Self, SettingsError> {
        self.registry.register(group)?;
        Ok(self)
    }

    pub fn with_store(mut self, store: SettingsStore) -> Self {
        self.store = Some(store);
        self
    }
}

impl ServiceProvider for SettingsServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        let cfg = app.config().section::<AdminSettingsConfig>().clone();
        let store = match &self.store {
            Some(store) => store.clone(),
            None => SettingsStore::new(cfg.parsed_locales(), cfg.default_locale)
                .expect("invalid SAOLA_SETTINGS_LOCALES / SAOLA_SETTINGS_DEFAULT_LOCALE configuration"),
        };

        app.instance(self.registry.clone());
        app.instance(store);
    }
}

#[derive(Debug, Clone, Section)]
pub struct AdminResourceConfig {
    #[env("APP_KEY", default = "")]
    pub app_key: String,
}

/// Registers an [`AdminRegistry`] and the [`RevisionKey`] (from `APP_KEY`) in the container.
#[derive(Debug, Clone, Default)]
pub struct ResourceServiceProvider {
    registry: resource::AdminRegistry,
}

impl ResourceServiceProvider {
    pub fn new(registry: resource::AdminRegistry) -> Self { Self { registry } }
}

impl ServiceProvider for ResourceServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        let key = app.config().section::<AdminResourceConfig>().app_key.clone();
        app.instance(self.registry.clone());
        app.instance(resource::RevisionKey::new(key));
    }
}

pub mod prelude {
    pub use crate::{
        AdminSettingsConfig, FieldKind, FieldKindSchema, MAX_BODY_BYTES, SettingsAuthorizer,
        SettingsDocument, SettingsError, SettingsField, SettingsFieldSchema, SettingsGroup,
        SettingsGroupSchema, SettingsPatch, SettingsRegistry, SettingsServiceProvider,
        SettingsStore, create_settings_table,
    };
}
