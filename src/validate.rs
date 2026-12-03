use std::collections::HashSet;

use serde_json::Value;

use crate::{ConfigField, Describe, FieldKind};

const RESERVED_IDS: [&str; 2] = ["install", "github-token"];
const ID_MAX_LEN: usize = 32;
const KEY_MAX_LEN: usize = 32;
const TEXT_MAX_CHARS: usize = 2048;
const SECRET_MAX_CHARS: usize = 4096;
const LIST_MAX_ITEMS: usize = 500;
const LIST_ITEM_MAX_CHARS: usize = 2048;

/// Checks one setting against its field. Shared by rpodder (admin PUT,
/// reconcile, sync) and plugins (tests).
///
/// The error names the key and never the value, which may be a secret.
pub fn validate_value(field: &ConfigField, value: &Value) -> Result<(), String> {
    match value_problem(field, value) {
        None => Ok(()),
        Some(problem) => Err(format!("{}: {problem}", field.key)),
    }
}

fn value_problem(field: &ConfigField, value: &Value) -> Option<String> {
    match field.kind {
        FieldKind::Text => {
            let Some(s) = value.as_str() else {
                return Some("must be a string".to_owned());
            };
            if s.chars().count() > TEXT_MAX_CHARS {
                return Some(format!("at most {TEXT_MAX_CHARS} characters"));
            }
            if field.required && s.trim().is_empty() {
                return Some("needs a value".to_owned());
            }
        }
        FieldKind::Secret => {
            let Some(s) = value.as_str() else {
                return Some("must be a string".to_owned());
            };
            if s.chars().count() > SECRET_MAX_CHARS {
                return Some(format!("at most {SECRET_MAX_CHARS} characters"));
            }
            if field.required && s.is_empty() {
                return Some("needs a value".to_owned());
            }
        }
        FieldKind::Number => {
            let finite = value.is_number() && value.as_f64().is_some_and(f64::is_finite);
            if !finite {
                return Some("must be a finite number".to_owned());
            }
        }
        FieldKind::Bool => {
            if !value.is_boolean() {
                return Some("must be true or false".to_owned());
            }
        }
        FieldKind::Select => {
            let Some(s) = value.as_str() else {
                return Some("must be a string".to_owned());
            };
            if !field.options.iter().any(|o| o.value == s) {
                return Some("must be one of the options".to_owned());
            }
        }
        FieldKind::TextList => {
            let Some(items) = value.as_array() else {
                return Some("must be a list of strings".to_owned());
            };
            if items.len() > LIST_MAX_ITEMS {
                return Some(format!("at most {LIST_MAX_ITEMS} items"));
            }
            for (i, item) in items.iter().enumerate() {
                let Some(s) = item.as_str() else {
                    return Some(format!("item {} must be a string", i + 1));
                };
                let len = s.trim().chars().count();
                if len == 0 || len > LIST_ITEM_MAX_CHARS {
                    return Some(format!(
                        "item {} must have 1 to {LIST_ITEM_MAX_CHARS} characters",
                        i + 1
                    ));
                }
            }
            if field.required && items.is_empty() {
                return Some("needs at least one item".to_owned());
            }
        }
    }
    None
}

/// Id pattern and reserved ids, `name` and `version` non-empty after trimming,
/// key pattern and uniqueness, `options` only and non-empty on Select, every
/// `default` valid for its kind, no default on a Secret.
///
/// The `contract` is not checked here: the host compares it with
/// [`CONTRACT_MAJOR`](crate::CONTRACT_MAJOR) itself.
///
/// The message quotes an id or a key only once it matched its pattern, so text
/// a plugin put in the wrong place never reaches a log line.
pub fn validate_describe(d: &Describe) -> Result<(), String> {
    if !is_valid_id(&d.id) {
        return Err(format!(
            "id must match ^[a-z0-9][a-z0-9-]{{0,{}}}$",
            ID_MAX_LEN - 1
        ));
    }
    if RESERVED_IDS.contains(&d.id.as_str()) {
        return Err(format!("id {} is reserved", d.id));
    }
    if d.name.trim().is_empty() {
        return Err("name is empty".to_owned());
    }
    if d.version.trim().is_empty() {
        return Err("version is empty".to_owned());
    }
    let mut keys = HashSet::new();
    for (i, field) in d.config.iter().enumerate() {
        if !is_valid_key(&field.key) {
            return Err(format!(
                "config field {}: key must match ^[a-z0-9_]{{1,{KEY_MAX_LEN}}}$",
                i + 1
            ));
        }
        let key = &field.key;
        if !keys.insert(key.as_str()) {
            return Err(format!("config field {key}: duplicate key"));
        }
        let is_select = field.kind == FieldKind::Select;
        if is_select && field.options.is_empty() {
            return Err(format!(
                "config field {key}: a select needs at least one option"
            ));
        }
        if !is_select && !field.options.is_empty() {
            return Err(format!(
                "config field {key}: options are only for select fields"
            ));
        }
        if let Some(default) = &field.default {
            if field.kind == FieldKind::Secret {
                return Err(format!(
                    "config field {key}: a secret cannot have a default"
                ));
            }
            if let Some(problem) = value_problem(field, default) {
                return Err(format!("config field {key}: invalid default: {problem}"));
            }
        }
    }
    Ok(())
}

fn is_valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    let Some((first, rest)) = bytes.split_first() else {
        return false;
    };
    bytes.len() <= ID_MAX_LEN
        && (first.is_ascii_lowercase() || first.is_ascii_digit())
        && rest
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn is_valid_key(key: &str) -> bool {
    (1..=KEY_MAX_LEN).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}
