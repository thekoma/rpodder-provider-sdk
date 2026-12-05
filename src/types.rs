use std::fmt;
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// What a plugin is, and the settings it needs. Answered by `describe`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Describe {
    /// `^[a-z0-9][a-z0-9-]{0,31}$`; `install` and `github-token` are reserved.
    pub id: String,
    /// Non-empty.
    pub name: String,
    /// Non-empty; semver recommended.
    pub version: String,
    /// The [`CONTRACT_MAJOR`](crate::CONTRACT_MAJOR) the plugin was built against.
    pub contract: u32,
    /// Bump when `config` changes shape.
    #[serde(default)]
    pub config_version: u32,
    #[serde(default)]
    pub config: Vec<ConfigField>,
    /// The plugin answers `media()` with [`Media::File`] for episodes it lists
    /// with `media: None`. Hosts keep such episodes only when this is true.
    #[serde(default, skip_serializing_if = "is_false")]
    pub media: bool,
    /// Host names (lowercase, no scheme, port or path) of pages a user can
    /// paste to add a podcast. Non-empty means the plugin answers `resolve()`.
    /// Matched exactly: list every variant (`www.youtube.com`, `youtube.com`,
    /// `m.youtube.com`, `youtu.be`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
    /// A square PNG or WebP of at most [`ICON_MAX_BYTES`](crate::ICON_MAX_BYTES)
    /// as a data URI (`data:image/png;base64,…` or `data:image/webp;base64,…`),
    /// shown beside the plugin's name. Build it with
    /// [`icon_data_uri`](crate::icon_data_uri). Hosts ignore an icon that
    /// [`parse_icon`](crate::parse_icon) refuses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// Written by hand so that `contract` is [`CONTRACT_MAJOR`](crate::CONTRACT_MAJOR):
/// everything else is empty, 0 or false. `Describe { id, name, version,
/// ..Default::default() }` is a valid describe once the strings are set.
impl Default for Describe {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            version: String::new(),
            contract: crate::CONTRACT_MAJOR,
            config_version: 0,
            config: Vec::new(),
            media: false,
            sources: Vec::new(),
            icon: None,
        }
    }
}

/// One setting of a plugin, rendered by rpodder as a form control.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ConfigField {
    /// `^[a-z0-9_]{1,32}$`, unique within `config`.
    pub key: String,
    pub label: String,
    pub kind: FieldKind,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub help: Option<String>,
    /// Valid for `kind`; never on a [`FieldKind::Secret`].
    #[serde(default)]
    pub default: Option<serde_json::Value>,
    /// [`FieldKind::Select`] only, at least one.
    #[serde(default)]
    pub options: Vec<SelectOption>,
    /// Only with [`FieldKind::Secret`]: the value may hold newlines and up to
    /// [`MULTILINE_SECRET_MAX_CHARS`](crate::MULTILINE_SECRET_MAX_CHARS)
    /// chars; hosts show a multi-line input.
    #[serde(default, skip_serializing_if = "is_false")]
    pub multiline: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SelectOption {
    pub value: String,
    pub label: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    #[default]
    Text,
    Secret,
    Number,
    Bool,
    Select,
    TextList,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProviderPodcast {
    /// Stable, unique within the provider; 1-128 chars, no control characters,
    /// not `.` or `..`.
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: Option<String>,
    /// An http(s) URL.
    #[serde(default)]
    pub image: Option<String>,
    /// The website.
    #[serde(default)]
    pub link: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProviderEpisode {
    /// Stable, unique within the podcast.
    pub id: String,
    pub title: String,
    /// May be HTML.
    #[serde(default)]
    pub description: String,
    /// rpodder uses `id` when None.
    #[serde(default)]
    pub guid: Option<String>,
    #[serde(default)]
    pub link: Option<String>,
    #[serde(default)]
    pub released: Option<DateTime<Utc>>,
    /// Seconds.
    #[serde(default)]
    pub duration: Option<i64>,
    /// Bytes.
    #[serde(default)]
    pub filesize: Option<i64>,
    #[serde(default)]
    pub mimetype: Option<String>,
    /// A public http(s) URL; None means the audio is only reachable through `media()`.
    /// rpodder identifies an episode by this URL: it must not change, or the
    /// episode is stored a second time.
    #[serde(default)]
    pub media: Option<String>,
}

/// The answer of `media`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Media {
    Url {
        url: String,
        #[serde(default)]
        expires_at: Option<DateTime<Utc>>,
    },
    /// The bytes are already written to `dest`.
    File { mime: String, size: u64 },
}

/// What `media()` gets.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaRequest {
    /// [`ProviderPodcast::id`].
    pub podcast: String,
    /// [`ProviderEpisode::id`].
    pub episode: String,
    /// The plugin writes the file here for [`Media::File`].
    pub dest: PathBuf,
    /// Answer `BadRequest("too large")` rather than write more than this.
    pub max_bytes: Option<u64>,
    /// Download no faster than this, in bytes per second.
    pub max_rate: Option<u64>,
}

// serde's `skip_serializing_if` passes a reference.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false(value: &bool) -> bool {
    !*value
}

/// The settings, one JSON value per key: Text, Secret, Select → string;
/// Number → number; Bool → bool; TextList → array of strings.
///
/// It serializes as a plain JSON object. `Debug` prints the keys only, so a
/// stray `{:?}` never logs a password.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Config(pub serde_json::Map<String, serde_json::Value>);

impl Config {
    pub fn str(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(serde_json::Value::as_str)
    }

    pub fn f64(&self, key: &str) -> Option<f64> {
        self.0.get(key).and_then(serde_json::Value::as_f64)
    }

    pub fn bool(&self, key: &str) -> Option<bool> {
        self.0.get(key).and_then(serde_json::Value::as_bool)
    }

    /// The strings of a list; empty when the key is missing or not a list.
    pub fn list(&self, key: &str) -> Vec<&str> {
        match self.0.get(key) {
            Some(serde_json::Value::Array(items)) => {
                items.iter().filter_map(serde_json::Value::as_str).collect()
            }
            _ => Vec::new(),
        }
    }
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("keys", &self.0.keys().collect::<Vec<_>>())
            .finish()
    }
}
