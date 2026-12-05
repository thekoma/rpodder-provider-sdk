//! The contract between rpodder and its provider plugins.
//!
//! A provider turns a service that publishes podcasts behind a login into
//! podcasts and episodes that rpodder stores and serves as RSS feeds.
//!
//! - Plugin side (no feature): implement [`Provider`] and call [`run`] from `main`.
//!   [`serve_io`] is the same loop over any reader and writer, for tests.
//! - Host side (feature `host`, Unix only): [`ProcessProvider`] spawns a plugin
//!   executable and implements [`Provider`] by talking to it over stdio.
//! - Tests (feature `fake`): [`FakeProvider`] and the `rpodder-provider-fake` binary.
//!
//! See the README for the protocol and the rules plugins must follow.

mod error;
mod icon;
mod protocol;
mod provider;
mod serve;
mod types;
mod validate;

#[cfg(feature = "fake")]
mod fake;
#[cfg(feature = "host")]
mod host;

/// The contract major version. A plugin built against another major is refused.
pub const CONTRACT_MAJOR: u32 = 1;

pub use error::ProviderError;
pub use icon::{ICON_MAX_BYTES, Icon, icon_data_uri, parse_icon};
pub use provider::Provider;
pub use serve::{run, serve_io};
pub use types::{
    Config, ConfigField, Describe, FieldKind, Media, MediaRequest, ProviderEpisode,
    ProviderPodcast, SelectOption,
};
pub use validate::{MULTILINE_SECRET_MAX_CHARS, validate_describe, validate_value};

#[cfg(feature = "fake")]
pub use fake::FakeProvider;
#[cfg(feature = "host")]
pub use host::{ProcessProvider, ProcessStatus, SpawnOptions, truncate_line};

/// Compiles the README's example as a doctest, so it cannot drift from the API.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
