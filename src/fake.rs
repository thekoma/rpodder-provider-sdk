use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};

use crate::{
    CONTRACT_MAJOR, Config, ConfigField, Describe, FieldKind, Media, MediaRequest, Provider,
    ProviderEpisode, ProviderError, ProviderPodcast, SelectOption,
};

const FAIL_CHOICES: [&str; 6] = ["none", "auth", "limited", "bad_request", "crash", "hang"];
const HANG: Duration = Duration::from_secs(3600);
const CRASH_EXIT_STATUS: i32 = 3;

/// A provider with fixed data, steered by its own settings, for the SDK's and
/// rpodder's tests.
///
/// - `fail` makes `check`, `podcasts`, `episodes` and `media` fail (`auth`,
///   `limited`, `bad_request`, `crash`, `hang`); with `fail_podcast` set, only
///   `episodes` and `media` of that podcast fail.
/// - `title_suffix` is appended to every episode title, so a test changes the
///   data by changing the config.
/// - [`with_sources`](Self::with_sources) and
///   [`with_file_media`](Self::with_file_media) turn on `resolve` and `File`
///   answers.
///
/// Clones share the call counters, so a test keeps a clone to read them.
#[derive(Clone, Debug)]
pub struct FakeProvider {
    describe: Describe,
    media_base: String,
    exit_on_crash: bool,
    file_media: Option<Vec<u8>>,
    media_calls: Arc<AtomicUsize>,
    episodes_calls: Arc<AtomicUsize>,
}

impl Default for FakeProvider {
    fn default() -> Self {
        Self {
            describe: Describe {
                id: "fake".to_owned(),
                name: "Fake".to_owned(),
                version: "1.0.0".to_owned(),
                contract: CONTRACT_MAJOR,
                config_version: 1,
                config: Self::default_fields(),
                ..Describe::default()
            },
            media_base: "https://media.test".to_owned(),
            exit_on_crash: false,
            file_media: None,
            media_calls: Arc::default(),
            episodes_calls: Arc::default(),
        }
    }
}

impl FakeProvider {
    /// `token` (secret, required), `fail` (select, default `none`),
    /// `fail_podcast` and `title_suffix` (optional text).
    pub fn default_fields() -> Vec<ConfigField> {
        vec![
            ConfigField {
                key: "token".to_owned(),
                label: "Token".to_owned(),
                kind: FieldKind::Secret,
                required: true,
                help: None,
                default: None,
                ..ConfigField::default()
            },
            ConfigField {
                key: "fail".to_owned(),
                label: "Fail".to_owned(),
                kind: FieldKind::Select,
                required: false,
                help: None,
                default: Some(serde_json::Value::from("none")),
                options: FAIL_CHOICES
                    .iter()
                    .map(|choice| SelectOption {
                        value: (*choice).to_owned(),
                        label: (*choice).to_owned(),
                    })
                    .collect(),
                ..ConfigField::default()
            },
            ConfigField {
                key: "fail_podcast".to_owned(),
                label: "Podcast that fails".to_owned(),
                kind: FieldKind::Text,
                required: false,
                help: None,
                default: None,
                ..ConfigField::default()
            },
            ConfigField {
                key: "title_suffix".to_owned(),
                label: "Title suffix".to_owned(),
                kind: FieldKind::Text,
                required: false,
                help: None,
                default: None,
                ..ConfigField::default()
            },
        ]
    }

    /// Replaces the whole field list. To add a field, pass
    /// `[FakeProvider::default_fields(), vec![new]].concat()`.
    pub fn with_schema(mut self, config_version: u32, fields: Vec<ConfigField>) -> Self {
        self.describe.config_version = config_version;
        self.describe.config = fields;
        self
    }

    pub fn with_contract(mut self, contract: u32) -> Self {
        self.describe.contract = contract;
        self
    }

    pub fn with_version(mut self, version: &str) -> Self {
        self.describe.version = version.to_owned();
        self
    }

    /// Sets `describe.id`, so a host test can register two fakes.
    pub fn with_id(mut self, id: &str) -> Self {
        self.describe.id = id.to_owned();
        self
    }

    /// Sets `describe.icon` as given, unchecked.
    pub fn with_icon(mut self, data_uri: &str) -> Self {
        self.describe.icon = Some(data_uri.to_owned());
        self
    }

    /// The base of image and media URLs; default `https://media.test`.
    pub fn with_media_base(mut self, base: &str) -> Self {
        self.media_base = base.trim_end_matches('/').to_owned();
        self
    }

    /// Makes `fail = crash` exit the process with status 3 instead of returning
    /// `Crashed`. Only the binary uses it: in-process tests must not exit.
    pub fn with_exit_on_crash(mut self) -> Self {
        self.exit_on_crash = true;
        self
    }

    /// Declares `sources` and answers `resolve`: `https://<source>/<id>` (one
    /// path segment, no query) is podcast `<id>` titled `Fake <id>`; any other
    /// URL is `BadRequest("not a fake page")`. `episodes` of such a podcast
    /// (any id but `p1` and `p2`) is one episode `<id>-e1` without media.
    pub fn with_sources(mut self, sources: &[&str]) -> Self {
        self.describe.sources = sources.iter().map(|s| (*s).to_owned()).collect();
        self
    }

    /// Sets `describe.media` and answers `media` for every episode without a
    /// public URL (p2/e3, and each `<id>-e1`) by writing `bytes` to `dest`:
    /// `File { mime: "audio/mpeg", size }`. When `max_bytes` is smaller than
    /// `bytes` it writes nothing and answers `BadRequest("too large")`.
    pub fn with_file_media(mut self, bytes: &[u8]) -> Self {
        self.describe.media = true;
        self.file_media = Some(bytes.to_vec());
        self
    }

    /// `media` calls so far, on this fake and its clones.
    pub fn media_calls(&self) -> usize {
        self.media_calls.load(Ordering::SeqCst)
    }

    /// `episodes` calls so far, on this fake and its clones.
    pub fn episodes_calls(&self) -> usize {
        self.episodes_calls.load(Ordering::SeqCst)
    }

    /// The podcast id of a page this fake resolves.
    fn resolved_id<'a>(&self, url: &'a str) -> Option<&'a str> {
        let rest = url.strip_prefix("https://")?;
        let (host, id) = rest.split_once('/')?;
        let known = self.describe.sources.iter().any(|s| s == host);
        let plain = !id.is_empty() && !id.contains(['/', '?', '#']);
        (known && plain).then_some(id)
    }

    /// Applies `fail`. `podcast` is Some only for `episodes`.
    async fn fail_if_asked(
        &self,
        config: &Config,
        podcast: Option<&str>,
    ) -> Result<(), ProviderError> {
        let fail_podcast = config.str("fail_podcast").unwrap_or("").trim();
        if !fail_podcast.is_empty() && podcast != Some(fail_podcast) {
            return Ok(());
        }
        match config.str("fail").unwrap_or("none") {
            "auth" => Err(ProviderError::Auth("fake auth failure".to_owned())),
            "limited" => Err(ProviderError::Limited("fake limit".to_owned())),
            "bad_request" => Err(ProviderError::BadRequest("fake bad request".to_owned())),
            "crash" if self.exit_on_crash => std::process::exit(CRASH_EXIT_STATUS),
            "crash" => Err(ProviderError::Crashed("simulated crash".to_owned())),
            "hang" => {
                tokio::time::sleep(HANG).await;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn all_episodes(&self, podcast: &str, title_suffix: &str) -> Option<Vec<ProviderEpisode>> {
        if podcast != "p1" && podcast != "p2" {
            return self.resolved_episodes(podcast, title_suffix);
        }
        let episodes = (1..=3u32)
            .rev()
            .map(|n| {
                let media = if podcast == "p2" && n == 3 {
                    None
                } else {
                    Some(format!("{}/{podcast}/e{n}.mp3", self.media_base))
                };
                ProviderEpisode {
                    id: format!("e{n}"),
                    title: format!("Episode {n}{title_suffix}"),
                    description: format!("<p>Episode {n}</p>"),
                    guid: None,
                    link: None,
                    released: released(n),
                    duration: Some(600),
                    filesize: Some(1000),
                    mimetype: Some("audio/mpeg".to_owned()),
                    media,
                }
            })
            .collect();
        Some(episodes)
    }
}

impl FakeProvider {
    /// The one episode of a podcast added through `resolve`.
    fn resolved_episodes(&self, podcast: &str, title_suffix: &str) -> Option<Vec<ProviderEpisode>> {
        if self.describe.sources.is_empty() || podcast.is_empty() {
            return None;
        }
        Some(vec![ProviderEpisode {
            id: format!("{podcast}-e1"),
            title: format!("Fake {podcast} 1{title_suffix}"),
            description: String::new(),
            guid: None,
            link: None,
            released: released(1),
            duration: None,
            filesize: None,
            mimetype: Some("audio/mpeg".to_owned()),
            media: None,
        }])
    }
}

/// 2026-01-0N 06:00 UTC.
fn released(n: u32) -> Option<DateTime<Utc>> {
    Utc.with_ymd_and_hms(2026, 1, n, 6, 0, 0).single()
}

#[async_trait::async_trait]
impl Provider for FakeProvider {
    fn describe(&self) -> Describe {
        self.describe.clone()
    }

    async fn check(&self, config: &Config) -> Result<(), ProviderError> {
        self.fail_if_asked(config, None).await
    }

    async fn podcasts(&self, config: &Config) -> Result<Vec<ProviderPodcast>, ProviderError> {
        self.fail_if_asked(config, None).await?;
        Ok(vec![
            ProviderPodcast {
                id: "p1".to_owned(),
                title: "Fake <One>".to_owned(),
                description: "First fake podcast".to_owned(),
                author: Some("Fake Author".to_owned()),
                image: Some(format!("{}/p1.jpg", self.media_base)),
                link: Some("https://fake.test/p1".to_owned()),
                language: Some("it".to_owned()),
            },
            ProviderPodcast {
                id: "p2".to_owned(),
                title: "Fake Two".to_owned(),
                description: "Second fake podcast".to_owned(),
                author: None,
                image: None,
                link: None,
                language: None,
            },
        ])
    }

    async fn episodes(
        &self,
        config: &Config,
        podcast: &str,
        since: Option<DateTime<Utc>>,
    ) -> Result<Vec<ProviderEpisode>, ProviderError> {
        self.episodes_calls.fetch_add(1, Ordering::SeqCst);
        self.fail_if_asked(config, Some(podcast)).await?;
        let suffix = config.str("title_suffix").unwrap_or("");
        let Some(mut episodes) = self.all_episodes(podcast, suffix) else {
            return Err(ProviderError::BadRequest("unknown podcast".to_owned()));
        };
        if let Some(since) = since {
            episodes.retain(|e| e.released.is_some_and(|r| r >= since));
        }
        Ok(episodes)
    }

    async fn media(&self, config: &Config, request: &MediaRequest) -> Result<Media, ProviderError> {
        self.media_calls.fetch_add(1, Ordering::SeqCst);
        self.fail_if_asked(config, Some(&request.podcast)).await?;
        let Some(episodes) = self.all_episodes(&request.podcast, "") else {
            return Err(ProviderError::BadRequest("unknown podcast".to_owned()));
        };
        let Some(found) = episodes.into_iter().find(|e| e.id == request.episode) else {
            return Err(ProviderError::BadRequest("unknown episode".to_owned()));
        };
        if let Some(url) = found.media {
            return Ok(Media::Url {
                url,
                expires_at: None,
            });
        }
        let Some(bytes) = &self.file_media else {
            return Err(ProviderError::Unsupported);
        };
        let size = bytes.len() as u64;
        if request.max_bytes.is_some_and(|max| max < size) {
            return Err(ProviderError::BadRequest("too large".to_owned()));
        }
        std::fs::write(&request.dest, bytes)
            .map_err(|e| ProviderError::Internal(format!("cannot write the file: {e}")))?;
        Ok(Media::File {
            mime: "audio/mpeg".to_owned(),
            size,
        })
    }

    async fn resolve(&self, _config: &Config, url: &str) -> Result<ProviderPodcast, ProviderError> {
        if self.describe.sources.is_empty() {
            return Err(ProviderError::Unsupported);
        }
        let Some(id) = self.resolved_id(url) else {
            return Err(ProviderError::BadRequest("not a fake page".to_owned()));
        };
        Ok(ProviderPodcast {
            id: id.to_owned(),
            title: format!("Fake {id}"),
            description: String::new(),
            author: None,
            image: None,
            link: Some(url.to_owned()),
            language: None,
        })
    }
}
