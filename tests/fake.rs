//! The fake's data and its `fail`, `fail_podcast` and `title_suffix` settings,
//! which rpodder's tests rely on.
#![cfg(feature = "fake")]

use std::path::Path;

use chrono::{TimeZone, Utc};
use rpodder_provider_sdk::{
    CONTRACT_MAJOR, Config, ConfigField, FakeProvider, FieldKind, Media, MediaRequest, Provider,
    ProviderError, validate_describe,
};
use serde_json::{Value, json};

fn config(value: Value) -> Config {
    let Value::Object(map) = value else {
        unreachable!("tests pass JSON objects");
    };
    Config(map)
}

fn request(podcast: &str, episode: &str, dest: &Path) -> MediaRequest {
    MediaRequest {
        podcast: podcast.to_owned(),
        episode: episode.to_owned(),
        dest: dest.to_path_buf(),
        max_bytes: None,
        max_rate: None,
    }
}

fn titles(episodes: &[rpodder_provider_sdk::ProviderEpisode]) -> Vec<&str> {
    episodes.iter().map(|e| e.title.as_str()).collect()
}

#[test]
fn sdk_07_the_default_fake_passes_validate_describe() {
    let d = FakeProvider::default().describe();
    assert_eq!(validate_describe(&d), Ok(()));
    assert_eq!(
        (d.id.as_str(), d.name.as_str(), d.version.as_str()),
        ("fake", "Fake", "1.0.0")
    );
    assert_eq!((d.contract, d.config_version), (CONTRACT_MAJOR, 1));
    let keys: Vec<&str> = d.config.iter().map(|f| f.key.as_str()).collect();
    assert_eq!(keys, ["token", "fail", "fail_podcast", "title_suffix"]);
    let token = &d.config[0];
    assert_eq!(
        (token.kind, token.required, token.label.as_str()),
        (FieldKind::Secret, true, "Token")
    );
    let fail = &d.config[1];
    assert_eq!(fail.kind, FieldKind::Select);
    assert_eq!(fail.default, Some(json!("none")));
    let choices: Vec<&str> = fail.options.iter().map(|o| o.value.as_str()).collect();
    assert_eq!(
        choices,
        ["none", "auth", "limited", "bad_request", "crash", "hang"]
    );
    assert_eq!(d.config[2].label, "Podcast that fails");
    assert_eq!(d.config[3].label, "Title suffix");
}

#[test]
fn builders_change_the_describe() {
    let channels = ConfigField {
        key: "channels".to_owned(),
        label: "Channels".to_owned(),
        kind: FieldKind::TextList,
        required: true,
        ..ConfigField::default()
    };
    let d = FakeProvider::default()
        .with_schema(2, [FakeProvider::default_fields(), vec![channels]].concat())
        .with_contract(2)
        .with_version("2.0.0")
        .describe();
    assert_eq!(d.config_version, 2);
    assert_eq!(d.config.len(), 5);
    assert_eq!(d.contract, 2);
    assert_eq!(d.version, "2.0.0");

    let d = FakeProvider::default()
        .with_id("other")
        .with_icon("data:image/png;base64,x")
        .describe();
    assert_eq!(d.id, "other");
    assert_eq!(d.icon.as_deref(), Some("data:image/png;base64,x"));
    assert_eq!(FakeProvider::default().describe().icon, None);
}

#[tokio::test]
async fn podcasts_and_episodes_hold_the_documented_data() {
    let fake = FakeProvider::default().with_media_base("http://m.test/");
    let cfg = config(json!({"token": "t"}));

    let podcasts = fake.podcasts(&cfg).await.expect("podcasts");
    let p1 = &podcasts[0];
    assert_eq!(p1.id, "p1");
    assert_eq!(p1.title, "Fake <One>");
    assert_eq!(p1.description, "First fake podcast");
    assert_eq!(p1.author.as_deref(), Some("Fake Author"));
    assert_eq!(p1.image.as_deref(), Some("http://m.test/p1.jpg"));
    assert_eq!(p1.link.as_deref(), Some("https://fake.test/p1"));
    assert_eq!(p1.language.as_deref(), Some("it"));
    let p2 = &podcasts[1];
    assert_eq!(
        (p2.id.as_str(), p2.title.as_str(), p2.description.as_str()),
        ("p2", "Fake Two", "Second fake podcast")
    );
    assert!(p2.author.is_none() && p2.image.is_none() && p2.link.is_none());

    let episodes = fake.episodes(&cfg, "p1", None).await.expect("episodes");
    let e3 = &episodes[0];
    assert_eq!(e3.id, "e3");
    assert_eq!(e3.title, "Episode 3");
    assert_eq!(e3.description, "<p>Episode 3</p>");
    assert_eq!(
        e3.released,
        Utc.with_ymd_and_hms(2026, 1, 3, 6, 0, 0).single()
    );
    assert_eq!(
        (e3.duration, e3.filesize, e3.mimetype.as_deref()),
        (Some(600), Some(1000), Some("audio/mpeg"))
    );
    assert_eq!(e3.media.as_deref(), Some("http://m.test/p1/e3.mp3"));
    assert!(e3.guid.is_none() && e3.link.is_none());

    let p2_episodes = fake.episodes(&cfg, "p2", None).await.expect("episodes");
    let media: Vec<Option<&str>> = p2_episodes.iter().map(|e| e.media.as_deref()).collect();
    assert_eq!(
        media,
        [
            None,
            Some("http://m.test/p2/e2.mp3"),
            Some("http://m.test/p2/e1.mp3")
        ]
    );
}

#[tokio::test]
async fn episodes_keep_those_released_at_or_after_since() {
    let fake = FakeProvider::default();
    let since = Utc.with_ymd_and_hms(2026, 1, 2, 6, 0, 0).single();
    let episodes = fake
        .episodes(&config(json!({})), "p2", since)
        .await
        .expect("episodes");
    let ids: Vec<&str> = episodes.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, ["e3", "e2"]);
}

#[tokio::test]
async fn title_suffix_changes_every_episode_title() {
    let fake = FakeProvider::default();
    let episodes = fake
        .episodes(&config(json!({"title_suffix": " (v2)"})), "p1", None)
        .await
        .expect("episodes");
    assert_eq!(
        titles(&episodes),
        ["Episode 3 (v2)", "Episode 2 (v2)", "Episode 1 (v2)"]
    );
}

#[tokio::test]
async fn fail_applies_to_check_podcasts_and_episodes() {
    let fake = FakeProvider::default();
    let auth = config(json!({"fail": "auth"}));
    assert!(
        matches!(fake.check(&auth).await, Err(ProviderError::Auth(m)) if m == "fake auth failure")
    );
    assert!(matches!(
        fake.podcasts(&auth).await,
        Err(ProviderError::Auth(_))
    ));
    assert!(matches!(
        fake.episodes(&auth, "p1", None).await,
        Err(ProviderError::Auth(_))
    ));

    let limited = config(json!({"fail": "limited"}));
    assert!(
        matches!(fake.check(&limited).await, Err(ProviderError::Limited(m)) if m == "fake limit")
    );

    let bad = config(json!({"fail": "bad_request"}));
    assert!(matches!(
        fake.podcasts(&bad).await,
        Err(ProviderError::BadRequest(m)) if m == "fake bad request"
    ));

    let crash = config(json!({"fail": "crash"}));
    assert!(matches!(
        fake.check(&crash).await,
        Err(ProviderError::Crashed(m)) if m == "simulated crash"
    ));

    assert!(fake.check(&config(json!({"fail": "none"}))).await.is_ok());
    assert!(fake.check(&config(json!({}))).await.is_ok());
}

#[tokio::test]
async fn fail_podcast_limits_fail_to_that_podcasts_episodes() {
    let fake = FakeProvider::default();
    let cfg = config(json!({"fail": "bad_request", "fail_podcast": "p1"}));
    assert!(fake.check(&cfg).await.is_ok());
    assert_eq!(fake.podcasts(&cfg).await.expect("podcasts").len(), 2);
    assert!(matches!(
        fake.episodes(&cfg, "p1", None).await,
        Err(ProviderError::BadRequest(_))
    ));
    assert_eq!(fake.episodes(&cfg, "p2", None).await.expect("p2").len(), 3);
}

#[tokio::test]
async fn hang_sleeps() {
    let fake = FakeProvider::default();
    let hung = tokio::time::timeout(
        std::time::Duration::from_millis(50),
        fake.check(&config(json!({"fail": "hang"}))),
    )
    .await;
    assert!(hung.is_err(), "still sleeping");
}

#[tokio::test]
async fn unknown_podcast_and_media() {
    let fake = FakeProvider::default();
    let cfg = config(json!({}));
    assert!(matches!(
        fake.episodes(&cfg, "p9", None).await,
        Err(ProviderError::BadRequest(m)) if m == "unknown podcast"
    ));
    let dest = Path::new("/tmp/x");
    assert_eq!(
        fake.media(&cfg, &request("p1", "e1", dest))
            .await
            .expect("media"),
        Media::Url {
            url: "https://media.test/p1/e1.mp3".to_owned(),
            expires_at: None
        }
    );
    assert!(matches!(
        fake.media(&cfg, &request("p2", "e3", dest)).await,
        Err(ProviderError::Unsupported)
    ));
    assert!(matches!(
        fake.media(&cfg, &request("p1", "e9", dest)).await,
        Err(ProviderError::BadRequest(_))
    ));
}

#[tokio::test]
async fn sources_turn_on_resolve_and_one_episode_per_resolved_podcast() {
    let cfg = config(json!({}));
    assert!(matches!(
        FakeProvider::default()
            .resolve(&cfg, "https://fake.test/p9")
            .await,
        Err(ProviderError::Unsupported)
    ));

    let fake = FakeProvider::default().with_sources(&["fake.test"]);
    assert_eq!(fake.describe().sources, ["fake.test"]);
    assert!(validate_describe(&fake.describe()).is_ok());
    let podcast = fake
        .resolve(&cfg, "https://fake.test/p9")
        .await
        .expect("resolves");
    assert_eq!(podcast.id, "p9");
    assert_eq!(podcast.title, "Fake p9");
    for refused in [
        "https://fake.test/a/b",
        "https://fake.test/",
        "https://other.test/p9",
        "http://fake.test/p9",
        "https://fake.test/p9?x=1",
    ] {
        assert!(
            matches!(
                fake.resolve(&cfg, refused).await,
                Err(ProviderError::BadRequest(m)) if m == "not a fake page"
            ),
            "{refused}"
        );
    }

    let episodes = fake.episodes(&cfg, "p9", None).await.expect("episodes");
    assert_eq!(episodes.len(), 1);
    let e = &episodes[0];
    assert_eq!(e.id, "p9-e1");
    assert_eq!(e.title, "Fake p9 1");
    assert_eq!(e.media, None);
    assert_eq!(e.mimetype.as_deref(), Some("audio/mpeg"));
    assert_eq!(
        e.released,
        Utc.with_ymd_and_hms(2026, 1, 1, 6, 0, 0).single()
    );
    assert_eq!(fake.episodes_calls(), 1);
}

#[tokio::test]
async fn file_media_writes_the_bytes_to_dest_within_max_bytes() {
    let dir = tempfile::tempdir().expect("temp dir");
    let dest = dir.path().join("out");
    let cfg = config(json!({}));
    let fake = FakeProvider::default()
        .with_sources(&["fake.test"])
        .with_file_media(b"fake audio");
    let watcher = fake.clone();
    assert!(fake.describe().media);

    let answer = fake
        .media(&cfg, &request("p9", "p9-e1", &dest))
        .await
        .expect("media");
    assert_eq!(
        answer,
        Media::File {
            mime: "audio/mpeg".to_owned(),
            size: 10
        }
    );
    assert_eq!(std::fs::read(&dest).expect("written"), b"fake audio");

    let answer = fake
        .media(&cfg, &request("p2", "e3", &dest))
        .await
        .expect("p2/e3 has no public URL");
    assert!(matches!(answer, Media::File { size: 10, .. }));

    std::fs::remove_file(&dest).expect("remove");
    let small = MediaRequest {
        max_bytes: Some(9),
        ..request("p9", "p9-e1", &dest)
    };
    assert!(matches!(
        fake.media(&cfg, &small).await,
        Err(ProviderError::BadRequest(m)) if m == "too large"
    ));
    assert!(!dest.exists(), "nothing written past max_bytes");

    assert_eq!(watcher.media_calls(), 3, "clones share the counter");
}

#[tokio::test]
async fn fail_applies_to_media_of_the_failing_podcast() {
    let dir = tempfile::tempdir().expect("temp dir");
    let dest = dir.path().join("out");
    let fake = FakeProvider::default()
        .with_sources(&["fake.test"])
        .with_file_media(b"x");
    let cfg = config(json!({"fail": "auth", "fail_podcast": "p9"}));
    assert!(matches!(
        fake.media(&cfg, &request("p9", "p9-e1", &dest)).await,
        Err(ProviderError::Auth(_))
    ));
    fake.check(&cfg).await.expect("check is not that podcast");
    fake.media(&cfg, &request("p2", "e3", &dest))
        .await
        .expect("another podcast");
}
