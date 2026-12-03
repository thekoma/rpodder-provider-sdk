//! SDK tests 3 and 4: `ProcessProvider` running the `rpodder-provider-fake` binary.
#![cfg(all(feature = "host", feature = "fake"))]

use std::path::Path;
use std::time::Duration;

use rpodder_provider_sdk::{
    Config, ProcessProvider, ProcessStatus, Provider, ProviderError, SpawnOptions,
};
use serde_json::{Value, json};

const FAKE_BIN: &str = env!("CARGO_BIN_EXE_rpodder-provider-fake");

fn opts(work_dir: &Path) -> SpawnOptions {
    let mut opts = SpawnOptions::new(work_dir.to_path_buf(), "fake");
    opts.call_timeout = Duration::from_secs(1);
    opts
}

fn config(fail: &str) -> Config {
    let Value::Object(map) = json!({"token": "t", "fail": fail}) else {
        unreachable!("a JSON object literal");
    };
    Config(map)
}

#[tokio::test]
async fn sdk_03_process_provider_runs_the_fake_binary() {
    let dir = tempfile::tempdir().expect("temp dir");
    let fake = ProcessProvider::spawn(Path::new(FAKE_BIN), opts(dir.path()))
        .await
        .expect("spawn");
    assert_eq!(fake.describe().id, "fake");
    assert_eq!(fake.status(), ProcessStatus::Running);
    assert_eq!(
        fake.podcasts(&config("none"))
            .await
            .expect("podcasts")
            .len(),
        2
    );
    fake.check(&config("none")).await.expect("check");

    let hung = fake.check(&config("hang")).await;
    assert!(matches!(hung, Err(ProviderError::Timeout)), "{hung:?}");
    assert!(matches!(fake.status(), ProcessStatus::Down { .. }));

    assert_eq!(
        fake.podcasts(&config("none"))
            .await
            .expect("respawned")
            .len(),
        2
    );
    assert_eq!(fake.status(), ProcessStatus::Running);

    let crashed = fake.check(&config("crash")).await;
    let Err(ProviderError::Crashed(text)) = &crashed else {
        panic!("expected Crashed, got {crashed:?}");
    };
    assert!(text.contains("the plugin exited"), "{text}");
    assert!(matches!(fake.status(), ProcessStatus::Down { .. }));

    let episodes = fake
        .episodes(&config("none"), "p1", None)
        .await
        .expect("respawned");
    assert_eq!(episodes.len(), 3);
    assert_eq!(fake.status(), ProcessStatus::Running);

    let refused = fake.check(&config("auth")).await;
    assert!(matches!(refused, Err(ProviderError::Auth(ref m)) if m == "fake auth failure"));
    assert_eq!(
        fake.status(),
        ProcessStatus::Running,
        "an error reply leaves the process up"
    );

    fake.shutdown().await;
    assert!(matches!(fake.status(), ProcessStatus::Down { .. }));
    fake.check(&config("none"))
        .await
        .expect("respawned after shutdown");
    assert_eq!(fake.status(), ProcessStatus::Running);
}

#[tokio::test]
async fn sdk_04_overrides_contract_and_a_version_change_on_respawn() {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("fake-overrides.json"), r#"{"contract":2}"#).expect("write");
    let spawned = ProcessProvider::spawn(Path::new(FAKE_BIN), opts(dir.path())).await;
    assert!(
        matches!(spawned, Err(ProviderError::Incompatible(_))),
        "{spawned:?}"
    );

    let dir = tempfile::tempdir().expect("temp dir");
    let fake = ProcessProvider::spawn(Path::new(FAKE_BIN), opts(dir.path()))
        .await
        .expect("spawn");
    std::fs::write(
        dir.path().join("fake-overrides.json"),
        r#"{"version":"2.0.0"}"#,
    )
    .expect("write");
    let crashed = fake.check(&config("crash")).await;
    assert!(
        matches!(crashed, Err(ProviderError::Crashed(_))),
        "{crashed:?}"
    );

    let next = fake.check(&config("none")).await;
    let Err(ProviderError::Crashed(text)) = &next else {
        panic!("expected Crashed, got {next:?}");
    };
    assert!(text.contains("changed from 1.0.0 to 2.0.0"), "{text}");
    let ProcessStatus::Down { last_error } = fake.status() else {
        panic!("expected Down");
    };
    assert_eq!(&last_error, text);
    assert_eq!(
        fake.describe().version,
        "1.0.0",
        "the registered describe stays"
    );
}

#[tokio::test]
async fn overrides_config_version() {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(
        dir.path().join("fake-overrides.json"),
        r#"{"config_version":7}"#,
    )
    .expect("write");
    let fake = ProcessProvider::spawn(Path::new(FAKE_BIN), opts(dir.path()))
        .await
        .expect("spawn");
    assert_eq!(fake.describe().config_version, 7);
}
