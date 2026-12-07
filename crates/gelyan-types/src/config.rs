use std::collections::BTreeMap;
use std::str::FromStr;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{GelyanError, ScopeLevel};

/// Supported declarative field types rendered automatically in the Angular v22 Admin UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConfigFieldType {
    Text,
    Textarea,
    Secret,
    Integer,
    Decimal,
    Boolean,
    Select,
    MultiSelect,
    JsonTable,
}

/// Navigation category grouping declarative module configuration sections in the Admin UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConfigSectionCategory {
    Store,
    Payments,
    Shipping,
    Tax,
    Search,
    #[default]
    Extensions,
}

/// Localized label and optional description for a declarative configuration section, field, or option.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ConfigI18nText {
    /// Localized display label (e.g. `"Virement bancaire"`).
    pub label: String,
    /// Optional localized help text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Option entry for `Select` or `MultiSelect` declarative configuration fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ConfigSelectOption {
    pub value: String,
    pub label: String,
    /// Optional localized labels keyed by BCP 47 locale (e.g. `"fr-FR"`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub i18n: BTreeMap<String, ConfigI18nText>,
}

/// Declarative definition of a single configuration setting field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ConfigFieldSchema {
    /// Dot-separated setting path within the module (e.g. `instructions` or `sandbox_mode`).
    pub path: String,
    /// Human-readable label shown in the Admin settings form.
    pub label: String,
    /// Optional help text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Widget and validation type.
    pub field_type: ConfigFieldType,
    /// Whether the setting is mandatory when the module is enabled.
    #[serde(default)]
    pub required: bool,
    /// Optional default value (never populated for `Secret` fields).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_value: Option<serde_json::Value>,
    /// Allowed options for `Select` / `MultiSelect` fields.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<ConfigSelectOption>,
    /// Optional inclusive minimum for `Integer` fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<i64>,
    /// Optional inclusive maximum for `Integer` fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
    /// When `true`, rendered inside a collapsed "Réglages avancés" group in Admin.
    #[serde(default)]
    pub advanced: bool,
    /// Optional input unit affix (e.g. `"jours"`, `"min"`, `"g"`, `"EUR"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Optional localized labels and descriptions keyed by BCP 47 locale (e.g. `"fr-FR"`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub i18n: BTreeMap<String, ConfigI18nText>,
}

/// Declarative configuration section exposed by a Rust module via `gelyan-ext`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ConfigSectionSchema {
    /// Stable module identifier (e.g. `bank_transfer`, `stripe`, `shipping_standard`).
    pub module_id: String,
    /// Section identifier within the module.
    pub section_id: String,
    /// Human-readable section title.
    pub label: String,
    /// Optional section description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Minimum/target scope level at which the section can be configured.
    pub scope_level: ScopeLevel,
    /// Target Admin settings page category (`store | payments | shipping | tax | search | extensions`).
    #[serde(default)]
    pub category: ConfigSectionCategory,
    /// Display ordering priority within `category` (lower numbers appear first).
    #[serde(default)]
    pub order: i32,
    /// Optional localized title and description keyed by BCP 47 locale (e.g. `"fr-FR"`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub i18n: BTreeMap<String, ConfigI18nText>,
    /// Ordered list of declarative configuration fields.
    pub fields: Vec<ConfigFieldSchema>,
}

impl ConfigFieldSchema {
    /// Validate invariants of a declarative configuration field definition.
    ///
    /// Enforces:
    /// - `path` is non-empty and uses safe dot/snake characters.
    /// - `min <= max` when both bounds are provided.
    /// - `Secret` fields MUST NOT declare a `default_value`.
    /// - `Select` / `MultiSelect` fields MUST declare at least one option.
    /// - Any `default_value` conforms to [`Self::validate_value`].
    pub fn validate(&self) -> Result<(), GelyanError> {
        if self.path.trim().is_empty()
            || !self.path.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-')
            })
        {
            let mut fields = BTreeMap::new();
            fields.insert(
                self.path.clone(),
                vec!["path must be non-empty lowercase ASCII [a-z0-9_.-]".to_owned()],
            );
            return Err(GelyanError::Validation {
                code: "invalid_config_schema".to_owned(),
                message: format!("invalid config field path '{}'", self.path),
                fields,
            });
        }

        if let (Some(min), Some(max)) = (self.min, self.max)
            && min > max
        {
            let mut fields = BTreeMap::new();
            fields.insert(
                self.path.clone(),
                vec![format!("min ({min}) cannot exceed max ({max})")],
            );
            return Err(GelyanError::Validation {
                code: "invalid_config_schema".to_owned(),
                message: format!("invalid bounds on config field '{}'", self.path),
                fields,
            });
        }

        if matches!(
            self.field_type,
            ConfigFieldType::Select | ConfigFieldType::MultiSelect
        ) && self.options.is_empty()
        {
            let mut fields = BTreeMap::new();
            fields.insert(
                self.path.clone(),
                vec!["select/multi_select fields must define at least one option".to_owned()],
            );
            return Err(GelyanError::Validation {
                code: "invalid_config_schema".to_owned(),
                message: format!("select config field '{}' has no options", self.path),
                fields,
            });
        }

        let Some(default_value) = &self.default_value else {
            return Ok(());
        };

        if self.field_type == ConfigFieldType::Secret {
            let mut fields = BTreeMap::new();
            fields.insert(
                self.path.clone(),
                vec!["Secret fields must not define a default_value".to_owned()],
            );
            return Err(GelyanError::Validation {
                code: "invalid_config_schema".to_owned(),
                message: format!(
                    "secret config field '{}' cannot have a default value",
                    self.path
                ),
                fields,
            });
        }

        self.validate_value(default_value).map_err(|err| match err {
            GelyanError::Validation {
                message, fields, ..
            } => GelyanError::Validation {
                code: "invalid_config_schema".to_owned(),
                message,
                fields,
            },
            other => other,
        })
    }

    /// Validate a runtime JSON value against this field's declared type, options, and numeric bounds.
    pub fn validate_value(&self, value: &serde_json::Value) -> Result<(), GelyanError> {
        let mut err_msg: Option<String> = None;

        match self.field_type {
            ConfigFieldType::Text | ConfigFieldType::Textarea => {
                if !value.is_string() {
                    err_msg = Some("must be a string".to_owned());
                }
            }
            ConfigFieldType::Secret => match value.as_str() {
                Some(s) if !s.is_empty() => {}
                _ => err_msg = Some("secret value must be a non-empty string".to_owned()),
            },
            ConfigFieldType::Boolean => {
                if !value.is_boolean() {
                    err_msg = Some("must be a boolean".to_owned());
                }
            }
            ConfigFieldType::Integer => match value.as_i64() {
                Some(n) => {
                    if let Some(min) = self.min
                        && n < min
                    {
                        err_msg = Some(format!("must be >= {min}"));
                    } else if let Some(max) = self.max
                        && n > max
                    {
                        err_msg = Some(format!("must be <= {max}"));
                    }
                }
                None => err_msg = Some("must be an integer".to_owned()),
            },
            ConfigFieldType::Decimal => match value.as_str() {
                Some(raw) if Decimal::from_str(raw).is_ok() => {}
                _ => {
                    err_msg = Some(
                        "Decimal value must be a base-10 string (never a JSON number)".to_owned(),
                    );
                }
            },
            ConfigFieldType::Select => match value.as_str() {
                Some(selected) if self.options.iter().any(|o| o.value == selected) => {}
                _ => err_msg = Some("must be one of the declared select options".to_owned()),
            },
            ConfigFieldType::MultiSelect => match value.as_array() {
                Some(arr)
                    if arr.iter().all(|v| {
                        v.as_str()
                            .is_some_and(|s| self.options.iter().any(|o| o.value == s))
                    }) => {}
                _ => {
                    err_msg =
                        Some("must be an array of declared multi_select option values".to_owned());
                }
            },
            ConfigFieldType::JsonTable => match value.as_array() {
                Some(rows) if rows.iter().all(serde_json::Value::is_object) => {}
                _ => err_msg = Some("must be a JSON array of objects".to_owned()),
            },
        }

        if let Some(reason) = err_msg {
            let mut fields = BTreeMap::new();
            fields.insert(self.path.clone(), vec![reason.clone()]);
            return Err(GelyanError::Validation {
                code: "invalid_config_value".to_owned(),
                message: format!("invalid value for config field '{}': {reason}", self.path),
                fields,
            });
        }

        Ok(())
    }
}

impl ConfigI18nText {
    /// Construct a localized label with an optional description.
    #[must_use]
    pub fn new(label: impl Into<String>, description: Option<impl Into<String>>) -> Self {
        Self {
            label: label.into(),
            description: description.map(Into::into),
        }
    }
}

impl ConfigSectionSchema {
    /// Validate all fields in this configuration section (and reject duplicate paths within the section).
    pub fn validate(&self) -> Result<(), GelyanError> {
        let mut seen = std::collections::BTreeSet::new();
        for field in &self.fields {
            if !seen.insert(field.path.as_str()) {
                let mut fields = BTreeMap::new();
                fields.insert(
                    field.path.clone(),
                    vec!["duplicate field path within section".to_owned()],
                );
                return Err(GelyanError::Validation {
                    code: "invalid_config_schema".to_owned(),
                    message: format!(
                        "duplicate config field path '{}' in module '{}'",
                        field.path, self.module_id
                    ),
                    fields,
                });
            }
            field.validate()?;
        }
        Ok(())
    }

    /// Assert that the section, every field, and every select option provide a non-empty localized
    /// label for `locale` (used to enforce mandatory `fr-FR` labels on all first-party modules).
    pub fn assert_has_locale(&self, locale: &str) -> Result<(), String> {
        let has_non_empty = |map: &BTreeMap<String, ConfigI18nText>| {
            map.get(locale).is_some_and(|t| !t.label.trim().is_empty())
        };
        if !has_non_empty(&self.i18n) {
            return Err(format!(
                "config section '{}.{}' is missing non-empty i18n['{locale}'].label",
                self.module_id, self.section_id
            ));
        }
        for field in &self.fields {
            if !has_non_empty(&field.i18n) {
                return Err(format!(
                    "config field '{}.{}.{}' is missing non-empty i18n['{locale}'].label",
                    self.module_id, self.section_id, field.path
                ));
            }
            for opt in &field.options {
                if !has_non_empty(&opt.i18n) {
                    return Err(format!(
                        "config select option '{}.{}.{}:{}' is missing non-empty i18n['{locale}'].label",
                        self.module_id, self.section_id, field.path, opt.value
                    ));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decimal_field(default_value: Option<serde_json::Value>) -> ConfigFieldSchema {
        ConfigFieldSchema {
            path: "free_shipping_threshold".to_owned(),
            label: "Free Shipping Threshold".to_owned(),
            description: None,
            field_type: ConfigFieldType::Decimal,
            required: false,
            default_value,
            options: Vec::new(),
            min: None,
            max: None,
            advanced: false,
            unit: Some("EUR".to_owned()),
            i18n: BTreeMap::new(),
        }
    }

    #[test]
    fn decimal_field_accepts_decimal_string_and_rejects_json_numbers() {
        assert!(
            decimal_field(Some(serde_json::json!("49.99")))
                .validate()
                .is_ok()
        );
        assert!(decimal_field(None).validate().is_ok());
        assert!(
            decimal_field(Some(serde_json::json!(49.99)))
                .validate()
                .is_err()
        );
        assert!(
            decimal_field(Some(serde_json::json!(50)))
                .validate()
                .is_err()
        );
        assert!(
            decimal_field(Some(serde_json::json!("not-a-decimal")))
                .validate()
                .is_err()
        );
    }

    #[test]
    fn secret_field_rejects_default_value() {
        let field = ConfigFieldSchema {
            path: "api_key".to_owned(),
            label: "API Key".to_owned(),
            description: None,
            field_type: ConfigFieldType::Secret,
            required: true,
            default_value: Some(serde_json::json!("hardcoded")),
            options: Vec::new(),
            min: None,
            max: None,
            advanced: false,
            unit: None,
            i18n: BTreeMap::new(),
        };
        assert!(field.validate().is_err());
    }

    #[test]
    fn integer_field_enforces_min_max_bounds() {
        let field = ConfigFieldSchema {
            path: "expiration_days".to_owned(),
            label: "Expiration Days".to_owned(),
            description: None,
            field_type: ConfigFieldType::Integer,
            required: true,
            default_value: Some(serde_json::json!(7)),
            options: Vec::new(),
            min: Some(1),
            max: Some(30),
            advanced: false,
            unit: Some("jours".to_owned()),
            i18n: BTreeMap::new(),
        };
        assert!(field.validate().is_ok());
        assert!(field.validate_value(&serde_json::json!(1)).is_ok());
        assert!(field.validate_value(&serde_json::json!(30)).is_ok());
        assert!(field.validate_value(&serde_json::json!(0)).is_err());
        assert!(field.validate_value(&serde_json::json!(31)).is_err());
        assert!(field.validate_value(&serde_json::json!("7")).is_err());
    }

    #[test]
    fn legacy_json_deserializes_with_safe_defaults() {
        let legacy = serde_json::json!({
            "module_id": "custom_ext",
            "section_id": "settings",
            "label": "Custom Extension",
            "scope_level": "channel",
            "fields": [{
                "path": "mode",
                "label": "Mode",
                "field_type": "select",
                "options": [{ "value": "a", "label": "Option A" }]
            }]
        });
        let section: ConfigSectionSchema = serde_json::from_value(legacy).unwrap();
        assert_eq!(section.category, ConfigSectionCategory::Extensions);
        assert_eq!(section.order, 0);
        assert!(section.i18n.is_empty());
        assert!(!section.fields[0].advanced);
        assert!(section.fields[0].unit.is_none());
        assert!(section.fields[0].i18n.is_empty());
        assert!(section.fields[0].options[0].i18n.is_empty());
        assert!(section.validate().is_ok());
    }
}
