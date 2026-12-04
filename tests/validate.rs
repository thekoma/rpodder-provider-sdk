//! Validation added in 0.2.0: multi-line secrets and `sources`.

use rpodder_provider_sdk::{
    ConfigField, Describe, FieldKind, MULTILINE_SECRET_MAX_CHARS, validate_describe, validate_value,
};
use serde_json::json;

fn secret(key: &str, multiline: bool) -> ConfigField {
    ConfigField {
        key: key.to_owned(),
        label: key.to_owned(),
        kind: FieldKind::Secret,
        multiline,
        ..ConfigField::default()
    }
}

fn describe(config: Vec<ConfigField>, sources: &[&str]) -> Describe {
    Describe {
        id: "demo".to_owned(),
        name: "Demo".to_owned(),
        version: "1.0.0".to_owned(),
        config_version: 1,
        config,
        sources: sources.iter().map(|s| (*s).to_owned()).collect(),
        ..Describe::default()
    }
}

#[test]
fn multiline_secret_limits() {
    let cookies = secret("cookies", true);
    let at_limit = format!(
        "# Netscape\n{}",
        "x".repeat(MULTILINE_SECRET_MAX_CHARS - 11)
    );
    assert_eq!(at_limit.chars().count(), MULTILINE_SECRET_MAX_CHARS);
    assert_eq!(validate_value(&cookies, &json!(at_limit)), Ok(()));

    let over = format!("{at_limit}x");
    let error = validate_value(&cookies, &json!(over)).expect_err("over the limit");
    assert_eq!(error, "cookies: at most 65536 characters");
    assert!(!error.contains("Netscape"), "never quotes the value");

    let line = secret("token", false);
    let error = validate_value(&line, &json!("x".repeat(4097))).expect_err("single-line limit");
    assert_eq!(error, "token: at most 4096 characters");
    assert_eq!(validate_value(&line, &json!("x".repeat(4096))), Ok(()));

    let required = ConfigField {
        required: true,
        ..secret("cookies", true)
    };
    assert_eq!(
        validate_value(&required, &json!("")),
        Err("cookies: needs a value".to_owned())
    );
}

#[test]
fn multiline_only_on_secret() {
    assert_eq!(
        validate_describe(&describe(vec![secret("cookies", true)], &[])),
        Ok(())
    );
    let text = ConfigField {
        kind: FieldKind::Text,
        ..secret("notes", true)
    };
    assert_eq!(
        validate_describe(&describe(vec![text], &[])),
        Err("config field notes: multiline is only for secret fields".to_owned())
    );
}

#[test]
fn sources_rules() {
    let ok = |sources: &[&str]| validate_describe(&describe(Vec::new(), sources));
    assert_eq!(ok(&[]), Ok(()));
    assert_eq!(
        ok(&[
            "www.youtube.com",
            "youtube.com",
            "m.youtube.com",
            "youtu.be"
        ]),
        Ok(())
    );
    let max = 253;
    let longest = format!("{}.test", "a".repeat(max - 5));
    assert_eq!(ok(&[longest.as_str()]), Ok(()));

    let too_long = format!("a{longest}");
    for bad in [
        "",
        "YouTube.com",
        "https://youtube.com",
        "youtube.com:443",
        "youtube.com/c",
        ".youtube.com",
        "youtube.com.",
        "you tube.com",
        "tok-123_secret",
        too_long.as_str(),
    ] {
        let error = ok(&["ok.test", bad]).expect_err(bad);
        assert!(error.starts_with("sources: entry 2 "), "{bad}: {error}");
        if !bad.is_empty() {
            assert!(!error.contains(bad), "never quotes the entry: {error}");
        }
    }

    assert_eq!(
        ok(&["a.test", "b.test", "a.test"]),
        Err("sources: entry 3 is a duplicate".to_owned())
    );

    let hosts: Vec<String> = (0..17).map(|i| format!("h{i}.test")).collect();
    let hosts: Vec<&str> = hosts.iter().map(String::as_str).collect();
    assert_eq!(ok(&hosts[..16]), Ok(()));
    assert_eq!(ok(&hosts), Err("sources: at most 16 host names".to_owned()));
}
