use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use serde::Serialize;
use serde_json::Value;

use super::SettingsError;

#[derive(Debug, Clone)]
pub enum FieldKind {
    Text { max_length: usize },
    /// Write-only text (SMTP password, API token): stored encrypted, never sent back to a client;
    /// the server reads it with `SettingsStore::values` or `SettingsStore::secret`.
    /// Must be neither localized nor public.
    Secret { max_length: usize },
    Boolean,
    Integer { min: i64, max: i64 },
    Select { options: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FieldKindSchema {
    Text {
        #[serde(rename = "maxLength")]
        max_length: usize,
    },
    Secret {
        #[serde(rename = "maxLength")]
        max_length: usize,
    },
    Boolean,
    Integer {
        min: i64,
        max: i64,
    },
    Select {
        options: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsFieldSchema {
    #[serde(flatten)]
    pub kind: FieldKindSchema,
    pub default: Value,
    pub localized: bool,
    pub locale_fallback: bool,
    pub public: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsGroupSchema {
    pub key: String,
    pub version: i32,
    pub localized: bool,
    pub fields: BTreeMap<String, SettingsFieldSchema>,
}

#[derive(Debug, Clone)]
pub struct SettingsField {
    pub kind: FieldKind,
    pub default: Value,
    pub localized: bool,
    pub locale_fallback: bool,
    pub public: bool,
}

impl SettingsField {
    pub fn new(kind: FieldKind, default: impl Into<Value>) -> Self {
        Self {
            kind,
            default: default.into(),
            localized: false,
            locale_fallback: true,
            public: false,
        }
    }

    pub fn schema(&self) -> SettingsFieldSchema {
        let kind = match &self.kind {
            FieldKind::Text { max_length } => FieldKindSchema::Text {
                max_length: *max_length,
            },
            FieldKind::Secret { max_length } => FieldKindSchema::Secret {
                max_length: *max_length,
            },
            FieldKind::Boolean => FieldKindSchema::Boolean,
            FieldKind::Integer { min, max } => FieldKindSchema::Integer {
                min: *min,
                max: *max,
            },
            FieldKind::Select { options } => FieldKindSchema::Select {
                options: options.clone(),
            },
        };
        SettingsFieldSchema {
            kind,
            default: self.default.clone(),
            localized: self.localized,
            locale_fallback: self.locale_fallback,
            public: self.public,
        }
    }

    pub(super) fn accepts(&self, value: &Value) -> bool {
        match &self.kind {
            FieldKind::Text { max_length } => {
                (1..=16_384).contains(max_length)
                    && value.as_str().is_some_and(|text| text.chars().count() <= *max_length)
            }
            FieldKind::Secret { max_length } => {
                (1..=16_384).contains(max_length)
                    && value.as_str().is_some_and(|text| text.chars().count() <= *max_length)
            }
            FieldKind::Boolean => value.is_boolean(),
            FieldKind::Integer { min, max } => {
                value.as_i64().is_some_and(|n| (*min..=*max).contains(&n))
            }
            FieldKind::Select { options } => {
                value.as_str().is_some_and(|text| options.iter().any(|option| option == text))
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct SettingsGroup {
    pub(super) key: String,
    pub(super) version: i32,
    pub(super) fields: BTreeMap<String, SettingsField>,
    /// Thứ tự khai báo, để form hiển thị đúng thứ tự tác giả sắp (BTreeMap sẽ xếp theo bảng chữ cái).
    pub(super) order: Vec<String>,
}

impl SettingsGroup {
    pub fn new(
        key: impl Into<String>,
        version: i32,
        fields: impl IntoIterator<Item = (impl Into<String>, SettingsField)>,
    ) -> Result<Self, SettingsError> {
        let key = key.into();
        if !valid_key(&key, true) || key.len() > 100 || version < 1 {
            return Err(SettingsError::InvalidSchema(key));
        }

        let mut group = Self { key, version, fields: BTreeMap::new(), order: Vec::new() };
        for (name, field) in fields {
            let name: String = name.into();
            let secret = matches!(field.kind, FieldKind::Secret { .. });
            if !valid_key(&name, false)
                || !field.accepts(&field.default)
                || (secret && (field.localized || field.public))
            {
                return Err(SettingsError::InvalidSchema(name));
            }
            match group.fields.entry(name) {
                Entry::Vacant(entry) => { group.order.push(entry.key().clone()); entry.insert(field); }
                Entry::Occupied(entry) => return Err(SettingsError::InvalidSchema(entry.key().clone())),
            }
        }
        if group.fields.is_empty() {
            return Err(SettingsError::InvalidSchema(group.key));
        }
        Ok(group)
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn version(&self) -> i32 {
        self.version
    }

    /// Các trường theo thứ tự khai báo.
    pub fn ordered_fields(&self) -> impl Iterator<Item = (&String, &SettingsField)> {
        self.order.iter().filter_map(|k| self.fields.get_key_value(k))
    }

    pub fn fields(&self) -> &BTreeMap<String, SettingsField> {
        &self.fields
    }

    pub fn has_localized_fields(&self) -> bool {
        self.fields.values().any(|field| field.localized)
    }

    pub fn schema(&self) -> SettingsGroupSchema {
        let fields = self
            .fields
            .iter()
            .map(|(name, field)| (name.clone(), field.schema()))
            .collect();
        SettingsGroupSchema {
            key: self.key.clone(),
            version: self.version,
            localized: self.has_localized_fields(),
            fields,
        }
    }
}

fn valid_key(key: &str, allow_dash: bool) -> bool {
    let mut bytes = key.bytes();
    bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'
                || (allow_dash && byte == b'-')
        })
}

#[derive(Debug, Clone, Default)]
pub struct SettingsRegistry {
    groups: BTreeMap<String, SettingsGroup>,
}

impl SettingsRegistry {
    pub fn register(&mut self, group: SettingsGroup) -> Result<(), SettingsError> {
        match self.groups.entry(group.key.clone()) {
            Entry::Vacant(entry) => { entry.insert(group); }
            Entry::Occupied(entry) => return Err(SettingsError::DuplicateGroup(entry.key().clone())),
        }
        Ok(())
    }

    pub fn get(&self, key: &str) -> Result<&SettingsGroup, SettingsError> {
        self.groups.get(key).ok_or_else(|| SettingsError::UnknownGroup(key.into()))
    }

    pub fn groups(&self) -> impl Iterator<Item = &SettingsGroup> {
        self.groups.values()
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.groups.keys().map(String::as_str)
    }
}
