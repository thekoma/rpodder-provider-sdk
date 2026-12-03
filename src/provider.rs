use std::path::Path;

use chrono::{DateTime, Utc};

use crate::{Config, Describe, Media, ProviderEpisode, ProviderError, ProviderPodcast};

/// A source of podcasts. Every call except `describe` carries the whole
/// configuration, so a plugin keeps no configure step and a restarted plugin
/// has no state to rebuild.
#[async_trait::async_trait]
pub trait Provider: Send + Sync + 'static {
    fn describe(&self) -> Describe;

    /// Ok when the credentials work. rpodder calls it at every sync cycle
    /// (every 30 min), so it must reuse a cached login rather than log in again.
    async fn check(&self, config: &Config) -> Result<(), ProviderError>;

    async fn podcasts(&self, config: &Config) -> Result<Vec<ProviderPodcast>, ProviderError>;

    /// Episodes released at or after `since` (all when None), newest first.
    /// The host does not filter again: it stores every episode returned,
    /// including those without `released`, and its store skips unchanged ones.
    async fn episodes(
        &self,
        config: &Config,
        podcast: &str,
        since: Option<DateTime<Utc>>,
    ) -> Result<Vec<ProviderEpisode>, ProviderError>;

    async fn media(
        &self,
        _config: &Config,
        _podcast: &str,
        _episode: &str,
        _dest: &Path,
    ) -> Result<Media, ProviderError> {
        Err(ProviderError::Unsupported)
    }
}
