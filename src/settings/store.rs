use std::collections::{BTreeMap, BTreeSet};

use laravel::db::{self, AnyTransaction, col, values};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use super::{FieldKind, SettingsError, SettingsGroup};

const TABLE: &str = "saola_settings";
type Fields = BTreeMap<String, Value>;

pub async fn create_settings_table(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create(TABLE, |table| {
            table.string("group_key").length(100).primary();
            table.integer("schema_version");
            table.big_integer("revision");
            table.text("document");
        })
        .await
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SettingsPatch {
    pub values: Fields,
    pub localized: BTreeMap<String, Fields>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct StoredDocument {
    #[serde(deserialize_with = "read_php_map")]
    values: Fields,
    #[serde(deserialize_with = "read_php_map")]
    localized: BTreeMap<String, Fields>,
}

fn read_php_map<'de, D, V>(deserializer: D) -> Result<BTreeMap<String, V>, D::Error>
where
    D: Deserializer<'de>,
    V: Deserialize<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum PhpMap<V> {
        Object(BTreeMap<String, V>),
        EmptyArray([(); 0]),
    }

    match PhpMap::deserialize(deserializer)? {
        PhpMap::Object(map) => Ok(map),
        PhpMap::EmptyArray([]) => Ok(BTreeMap::new()),
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsDocument {
    pub group: String,
    pub schema_version: i32,
    pub revision: i64,
    pub values: Fields,
    pub localized: BTreeMap<String, Fields>,
    pub content_locales: Vec<String>,
    pub default_locale: String,
}

#[derive(Debug, db::FromRow)]
struct Row {
    schema_version: i32,
    revision: i64,
    document: String,
}

#[derive(Debug, Clone)]
pub struct SettingsStore {
    locales: BTreeSet<String>,
    default_locale: String,
}

impl SettingsStore {
    pub fn new(
        locales: impl IntoIterator<Item = impl Into<String>>,
        default_locale: impl Into<String>,
    ) -> Result<Self, SettingsError> {
        let locales: BTreeSet<String> = locales.into_iter().map(Into::into).collect();
        let default_locale = default_locale.into();
        if !locales.contains(&default_locale) || locales.iter().any(|locale| !valid_locale(locale)) {
            return Err(SettingsError::InvalidSchema("content locales".into()));
        }
        Ok(Self { locales, default_locale })
    }

    /// The document as a client may see it: a stored secret shows as an empty string (present but
    /// unreadable), an unset one is absent.
    pub async fn read(&self, group: &SettingsGroup) -> Result<SettingsDocument, SettingsError> {
        let (revision, stored) = self.load(group).await?.unwrap_or_default();
        Ok(self.project(group, revision, stored, true))
    }

    async fn read_unmasked(&self, group: &SettingsGroup) -> Result<SettingsDocument, SettingsError> {
        let (revision, stored) = self.load(group).await?.unwrap_or_default();
        Ok(self.project(group, revision, stored, false))
    }

    /// Server-side only: the decrypted value of a `Secret` field, or `None` when unset or unreadable
    /// (for example after `APP_KEY` changed).
    pub async fn secret(&self, group: &SettingsGroup, key: &str) -> Result<Option<String>, SettingsError> {
        if !group.fields.get(key).is_some_and(|field| matches!(field.kind, FieldKind::Secret { .. })) {
            return Err(SettingsError::InvalidPatch(format!("values.{key}")));
        }
        let doc = self.read_unmasked(group).await?;
        Ok(doc.values.get(key).and_then(Value::as_str).filter(|text| !text.is_empty()).and_then(|text| laravel::crypt::decrypt_string(text).ok()))
    }

    pub async fn update(
        &self,
        group: &SettingsGroup,
        revision: i64,
        patch: SettingsPatch,
    ) -> Result<SettingsDocument, SettingsError> {
        self.validate(group, &patch)?;
        let existing = self.load(group).await?;
        let is_new = existing.is_none();
        let (current, mut stored) = existing.unwrap_or_default();
        if current != revision {
            return Err(SettingsError::Conflict);
        }
        let next_revision = revision.checked_add(1).ok_or(SettingsError::Conflict)?;
        let mut incoming = patch.values;
        for (key, value) in &mut incoming {
            if !group.fields.get(key).is_some_and(|field| matches!(field.kind, FieldKind::Secret { .. })) {
                continue;
            }
            if let Some(text) = value.as_str().filter(|text| !text.is_empty()) {
                *value = Value::String(laravel::crypt::encrypt_string(text).map_err(|e| SettingsError::InvalidPatch(e.to_string()))?);
            }
        }
        stored.values.extend(incoming);
        for (locale, fields) in patch.localized {
            stored.localized.entry(locale).or_default().extend(fields);
        }
        let document = serde_json::to_string(&stored)?;
        let changed = if is_new {
            db::table(TABLE)
                .insert_or_ignore(values! {
                    group_key: group.key.as_str(),
                    schema_version: group.version,
                    revision: next_revision,
                    document: document.as_str(),
                })
                .await?
        } else {
            db::table(TABLE)
                .filter(
                    col("group_key").eq(group.key.as_str())
                        & col("schema_version").eq(group.version)
                        & col("revision").eq(revision),
                )
                .update(values! { revision: next_revision, document: document.as_str() })
                .await?
        };
        if changed != 1 {
            return Err(SettingsError::Conflict);
        }
        Ok(self.project(group, next_revision, stored, true))
    }

    pub async fn values(
        &self,
        group: &SettingsGroup,
        locale: Option<&str>,
        public_only: bool,
    ) -> Result<BTreeMap<String, Value>, SettingsError> {
        let doc = self.read_unmasked(group).await?;
        let locale = locale.unwrap_or(&self.default_locale);
        if !doc.content_locales.is_empty() && !self.locales.contains(locale) {
            return Err(SettingsError::UnsupportedLocale(locale.into()));
        }
        let mut values = BTreeMap::new();
        for (key, field) in &group.fields {
            if public_only && !field.public {
                continue;
            }
            let stored = if field.localized {
                doc.localized.get(locale).and_then(|fields| fields.get(key)).or_else(|| {
                    if field.locale_fallback {
                        doc.localized.get(&self.default_locale).and_then(|fields| fields.get(key))
                    } else {
                        None
                    }
                })
            } else {
                doc.values.get(key)
            };
            let value = match (&field.kind, stored) {
                (FieldKind::Secret { .. }, Some(Value::String(text))) if !text.is_empty() => laravel::crypt::decrypt_string(text)
                    .map(Value::String)
                    .unwrap_or_else(|_| field.default.clone()),
                (_, stored) => stored.unwrap_or(&field.default).clone(),
            };
            values.insert(key.clone(), value);
        }
        Ok(values)
    }

    async fn load(&self, group: &SettingsGroup) -> Result<Option<(i64, StoredDocument)>, SettingsError> {
        let row = db::table(TABLE)
            .filter(col("group_key").eq(group.key.as_str()))
            .first::<Row>()
            .await?;
        let Some(row) = row else { return Ok(None); };
        if row.schema_version != group.version {
            return Err(SettingsError::SchemaVersion(group.key.clone()));
        }
        Ok(Some((row.revision, serde_json::from_str(&row.document)?)))
    }

    fn validate(&self, group: &SettingsGroup, patch: &SettingsPatch) -> Result<(), SettingsError> {
        if patch.values.is_empty() && patch.localized.values().all(BTreeMap::is_empty) {
            return Err(SettingsError::InvalidPatch("patch".into()));
        }
        for (key, value) in &patch.values {
            if !group.fields.get(key).is_some_and(|field| !field.localized && field.accepts(value)) {
                return Err(SettingsError::InvalidPatch(format!("values.{key}")));
            }
        }
        for (locale, fields) in &patch.localized {
            if !self.locales.contains(locale) {
                return Err(SettingsError::UnsupportedLocale(locale.clone()));
            }
            for (key, value) in fields {
                if !group.fields.get(key).is_some_and(|field| field.localized && field.accepts(value)) {
                    return Err(SettingsError::InvalidPatch(format!("localized.{locale}.{key}")));
                }
            }
        }
        Ok(())
    }

    fn project(&self, group: &SettingsGroup, revision: i64, mut stored: StoredDocument, mask: bool) -> SettingsDocument {
        stored.values.retain(|key, _| group.fields.get(key).is_some_and(|field| !field.localized));
        if mask {
            stored.values.retain(|key, value| {
                let secret = group.fields.get(key).is_some_and(|field| matches!(field.kind, FieldKind::Secret { .. }));
                !secret || value.as_str().is_some_and(|text| !text.is_empty())
            });
            for (key, value) in &mut stored.values {
                if group.fields.get(key).is_some_and(|field| matches!(field.kind, FieldKind::Secret { .. })) {
                    *value = Value::String(String::new());
                }
            }
        }
        stored.localized.retain(|locale, fields| {
            fields.retain(|key, _| group.fields.get(key).is_some_and(|field| field.localized));
            self.locales.contains(locale) && !fields.is_empty()
        });
        let localized = group.fields.values().any(|field| field.localized);
        SettingsDocument {
            group: group.key.clone(),
            schema_version: group.version,
            revision,
            values: stored.values,
            localized: stored.localized,
            content_locales: if localized { self.locales.iter().cloned().collect() } else { Vec::new() },
            default_locale: if localized { self.default_locale.clone() } else { String::new() },
        }
    }
}

fn valid_locale(locale: &str) -> bool {
    let mut parts = locale.split(['-', '_']);
    locale.len() <= 40
        && parts.next().is_some_and(|part| {
            (2..=3).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_alphabetic())
        })
        && parts.all(|part| {
            (2..=8).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
}
