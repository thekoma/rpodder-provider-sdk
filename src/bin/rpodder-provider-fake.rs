//! The fake provider as a plugin executable, for process tests.
//!
//! The host clears the environment, so the overrides come from
//! `fake-overrides.json` in the working directory:
//! `{"contract"?: u32, "version"?: string, "config_version"?: u32,
//! "sources"?: [string], "file_media"?: string}`. `file_media` is the text
//! that `media` writes as the file.

use std::io::ErrorKind;

use rpodder_provider_sdk::{FakeProvider, run};
use serde::Deserialize;

const OVERRIDES_FILE: &str = "fake-overrides.json";

#[derive(Default, Deserialize)]
struct Overrides {
    contract: Option<u32>,
    version: Option<String>,
    config_version: Option<u32>,
    sources: Option<Vec<String>>,
    file_media: Option<String>,
}

fn read_overrides() -> Overrides {
    let bytes = match std::fs::read(OVERRIDES_FILE) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Overrides::default(),
        Err(e) => {
            eprintln!("cannot read {OVERRIDES_FILE}: {e}");
            std::process::exit(2);
        }
    };
    match serde_json::from_slice(&bytes) {
        Ok(overrides) => overrides,
        Err(e) => {
            eprintln!(
                "{OVERRIDES_FILE} is not valid: line {} column {}",
                e.line(),
                e.column()
            );
            std::process::exit(2);
        }
    }
}

fn main() {
    let overrides = read_overrides();
    let mut fake = FakeProvider::default();
    if let Some(contract) = overrides.contract {
        fake = fake.with_contract(contract);
    }
    if let Some(version) = &overrides.version {
        fake = fake.with_version(version);
    }
    if let Some(config_version) = overrides.config_version {
        fake = fake.with_schema(config_version, FakeProvider::default_fields());
    }
    if let Some(sources) = &overrides.sources {
        let sources: Vec<&str> = sources.iter().map(String::as_str).collect();
        fake = fake.with_sources(&sources);
    }
    if let Some(file_media) = &overrides.file_media {
        fake = fake.with_file_media(file_media.as_bytes());
    }
    run(fake.with_exit_on_crash())
}
