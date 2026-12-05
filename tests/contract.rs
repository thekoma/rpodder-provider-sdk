//! SDK tests 1, 5, 6 and 7 (validation), plus the error kinds.

use rpodder_provider_sdk::{
    CONTRACT_MAJOR, Config, ConfigField, Describe, FieldKind, Media, ProviderError, SelectOption,
    validate_describe, validate_value,
};
use serde_json::{Value, json};

fn field(key: &str, kind: FieldKind, required: bool) -> ConfigField {
    ConfigField {
        key: key.to_owned(),
        label: key.to_owned(),
        kind,
        required,
        ..ConfigField::default()
    }
}

fn select(key: &str, values: &[&str]) -> ConfigField {
    ConfigField {
        options: values
            .iter()
            .map(|v| SelectOption {
                value: (*v).to_owned(),
                label: (*v).to_owned(),
            })
            .collect(),
        ..field(key, FieldKind::Select, false)
    }
}

fn describe(config: Vec<ConfigField>) -> Describe {
    Describe {
        id: "demo".to_owned(),
        name: "Demo".to_owned(),
        version: "1.0.0".to_owned(),
        contract: 1,
        config_version: 1,
        config,
        ..Describe::default()
    }
}

#[test]
fn sdk_01_minimal_describe_parses() {
    let d: Describe = serde_json::from_str(r#"{"id":"x","name":"X","version":"1","contract":1}"#)
        .expect("parses");
    assert_eq!(d.id, "x");
    assert_eq!(d.config_version, 0);
    assert!(d.config.is_empty());

    let d: Describe = serde_json::from_str(
        r#"{"id":"x","name":"X","version":"1","contract":1,
            "config":[{"key":"k","label":"K","kind":"text_list"}]}"#,
    )
    .expect("parses");
    let f = &d.config[0];
    assert_eq!(f.kind, FieldKind::TextList);
    assert!(!f.required && f.help.is_none() && f.default.is_none() && f.options.is_empty());
}

#[test]
fn icon_is_optional() {
    assert_eq!(Describe::default().icon, None);
    let plain = Describe {
        id: "x".to_owned(),
        name: "X".to_owned(),
        version: "1".to_owned(),
        ..Describe::default()
    };
    assert!(
        serde_json::to_value(&plain)
            .expect("json")
            .get("icon")
            .is_none()
    );

    let d: Describe = serde_json::from_str(
        r#"{"id":"x","name":"X","version":"1","contract":1,"icon":"data:image/png;base64,AAAA"}"#,
    )
    .expect("parses");
    assert_eq!(d.icon.as_deref(), Some("data:image/png;base64,AAAA"));
    assert!(
        validate_describe(&d).is_ok(),
        "an icon never makes a describe invalid"
    );
}

#[test]
fn media_has_the_documented_shape() {
    let url = Media::Url {
        url: "https://h/a.mp3".to_owned(),
        expires_at: None,
    };
    assert_eq!(
        serde_json::to_value(&url).expect("encodes"),
        json!({"kind": "url", "url": "https://h/a.mp3", "expires_at": null})
    );
    let file: Media =
        serde_json::from_value(json!({"kind": "file", "mime": "audio/mpeg", "size": 3}))
            .expect("parses");
    assert_eq!(
        file,
        Media::File {
            mime: "audio/mpeg".to_owned(),
            size: 3
        }
    );
}

#[test]
fn sdk_05_config_debug_shows_keys_and_no_values() {
    let Value::Object(map) = json!({"email": "me@example.test", "password": "hunter2"}) else {
        unreachable!("a JSON object literal");
    };
    let config = Config(map);
    let debug = format!("{config:?}");
    assert_eq!(debug, r#"Config { keys: ["email", "password"] }"#);
    assert!(!debug.contains("hunter2") && !debug.contains("me@example.test"));
}

#[test]
fn config_accessors() {
    let Value::Object(map) = json!({"s": "x", "n": 2.5, "b": true, "l": ["a", 1, "b"]}) else {
        unreachable!("a JSON object literal");
    };
    let config = Config(map);
    assert_eq!(config.str("s"), Some("x"));
    assert_eq!(config.str("n"), None);
    assert_eq!(config.f64("n"), Some(2.5));
    assert_eq!(config.bool("b"), Some(true));
    assert_eq!(config.list("l"), vec!["a", "b"]);
    assert!(config.list("missing").is_empty());
    assert_eq!(
        serde_json::to_value(&config).expect("encodes")["s"],
        json!("x"),
        "a plain JSON object"
    );
}

fn ok(f: &ConfigField, v: Value) {
    assert!(validate_value(f, &v).is_ok(), "{} should accept {v}", f.key);
}

fn bad(f: &ConfigField, v: Value) {
    assert!(
        validate_value(f, &v).is_err(),
        "{} should refuse {v}",
        f.key
    );
}

#[test]
fn sdk_06_validate_value_per_kind() {
    let text = field("text", FieldKind::Text, false);
    ok(&text, json!("abc"));
    ok(&text, json!(""));
    ok(&text, json!("é".repeat(2048)));
    bad(&text, json!("é".repeat(2049)));
    bad(&text, json!(5));
    bad(&text, json!(null));
    let text_req = field("text", FieldKind::Text, true);
    ok(&text_req, json!("a"));
    bad(&text_req, json!("  "));

    let secret = field("secret", FieldKind::Secret, false);
    ok(&secret, json!(""));
    ok(&secret, json!("x".repeat(4096)));
    bad(&secret, json!("x".repeat(4097)));
    bad(&secret, json!(true));
    let secret_req = field("secret", FieldKind::Secret, true);
    ok(&secret_req, json!(" "));
    bad(&secret_req, json!(""));

    let number = field("number", FieldKind::Number, false);
    ok(&number, json!(3));
    ok(&number, json!(-1.5));
    bad(&number, json!("3"));

    let boolean = field("bool", FieldKind::Bool, false);
    ok(&boolean, json!(true));
    ok(&boolean, json!(false));
    bad(&boolean, json!("true"));
    bad(&boolean, json!(1));

    let choice = select("choice", &["a", "b"]);
    ok(&choice, json!("a"));
    bad(&choice, json!("c"));
    bad(&choice, json!(1));

    let list = field("list", FieldKind::TextList, false);
    ok(&list, json!(["a", " b "]));
    ok(&list, json!([]));
    ok(&list, json!(vec!["x"; 500]));
    bad(&list, json!(vec!["x"; 501]));
    bad(&list, json!(["a", ""]));
    bad(&list, json!(["a", "   "]));
    bad(&list, json!([1]));
    bad(&list, json!("a"));
    bad(&list, json!(["y".repeat(2049)]));
    let list_req = field("list", FieldKind::TextList, true);
    ok(&list_req, json!(["a"]));
    bad(&list_req, json!([]));
}

#[test]
fn validate_value_names_the_key_and_never_the_value() {
    let secret = field("password", FieldKind::Secret, false);
    let long = "s3cr3t".repeat(1000);
    let message = validate_value(&secret, &json!(long)).expect_err("too long");
    assert!(message.starts_with("password: "), "{message}");
    assert!(!message.contains("s3cr3t"), "{message}");
}

#[test]
fn sdk_07_validate_describe_refuses_bad_schemas() {
    assert_eq!(validate_describe(&describe(vec![])), Ok(()));

    let refuse = |d: Describe, why: &str| {
        assert!(validate_describe(&d).is_err(), "should refuse: {why}");
    };

    refuse(
        describe(vec![
            field("a", FieldKind::Text, false),
            field("a", FieldKind::Bool, false),
        ]),
        "a duplicate key",
    );
    refuse(
        describe(vec![ConfigField {
            options: select("x", &["a"]).options,
            ..field("t", FieldKind::Text, false)
        }]),
        "options on a non-select",
    );
    refuse(describe(vec![select("s", &[])]), "a select with no options");
    refuse(
        describe(vec![ConfigField {
            default: Some(json!("three")),
            ..field("n", FieldKind::Number, false)
        }]),
        "a default of the wrong kind",
    );
    refuse(
        describe(vec![ConfigField {
            default: Some(json!("c")),
            ..select("s", &["a", "b"])
        }]),
        "a select default outside the options",
    );
    refuse(
        describe(vec![ConfigField {
            default: Some(json!("hunter2")),
            ..field("p", FieldKind::Secret, false)
        }]),
        "a default on a secret",
    );
    for id in ["install", "github-token"] {
        refuse(
            Describe {
                id: id.to_owned(),
                ..describe(vec![])
            },
            "a reserved id",
        );
    }
    for name in ["", "   "] {
        refuse(
            Describe {
                name: name.to_owned(),
                ..describe(vec![])
            },
            "an empty or blank name",
        );
    }
    refuse(
        Describe {
            version: String::new(),
            ..describe(vec![])
        },
        "an empty version",
    );
    for id in ["", "Demo", "-demo", "de_mo", &"a".repeat(33)] {
        refuse(
            Describe {
                id: id.to_owned(),
                ..describe(vec![])
            },
            "an id outside the pattern",
        );
    }
    for key in ["", "Key", "a-b", &"k".repeat(33)] {
        refuse(
            describe(vec![field(key, FieldKind::Text, false)]),
            "a key outside the pattern",
        );
    }

    assert_eq!(
        validate_describe(&Describe {
            id: format!("a{}", "-".repeat(31)),
            ..describe(vec![
                field(&"k".repeat(32), FieldKind::Text, false),
                ConfigField {
                    default: Some(json!("b")),
                    ..select("s", &["a", "b"])
                },
            ])
        }),
        Ok(()),
        "the longest id and key, and a valid default"
    );
}

#[test]
fn validate_describe_never_quotes_an_invalid_id_or_key() {
    let d = Describe {
        id: "tok-SECRET".to_owned(),
        ..describe(vec![])
    };
    let message = validate_describe(&d).expect_err("invalid id");
    assert!(!message.contains("SECRET"), "{message}");

    let d = describe(vec![field("TOKEN=abc", FieldKind::Text, false)]);
    let message = validate_describe(&d).expect_err("invalid key");
    assert!(!message.contains("abc"), "{message}");
}

#[test]
fn error_kind_and_detail() {
    let cases = [
        (ProviderError::Unsupported, "unsupported", ""),
        (ProviderError::Auth("a".into()), "auth", "a"),
        (ProviderError::Limited("l".into()), "limited", "l"),
        (ProviderError::Blocked("b".into()), "blocked", "b"),
        (ProviderError::BadRequest("r".into()), "bad_request", "r"),
        (ProviderError::Internal("i".into()), "internal", "i"),
        (ProviderError::Timeout, "timeout", ""),
        (ProviderError::Crashed("c".into()), "crashed", "c"),
        (ProviderError::Incompatible("v".into()), "incompatible", "v"),
    ];
    for (error, kind, detail) in cases {
        assert_eq!(error.kind(), kind);
        assert_eq!(error.detail(), detail);
    }
    assert_eq!(
        ProviderError::Auth("x".into()).to_string(),
        "authentication failed: x"
    );
}

#[test]
fn describe_without_new_keys_parses() {
    let d: Describe = serde_json::from_str(
        r#"{"id":"x","name":"X","version":"1","contract":1,"config_version":2,
            "config":[{"key":"pw","label":"Password","kind":"secret","required":true}]}"#,
    )
    .expect("a 0.1.0 describe parses");
    assert!(!d.media);
    assert!(d.sources.is_empty());
    assert!(!d.config[0].multiline);

    // And the new keys stay off the wire when unused, so a 0.1.0 host sees
    // the describe it knows.
    let wire = serde_json::to_value(&d).expect("encodes");
    assert!(wire.get("media").is_none() && wire.get("sources").is_none());
    assert!(wire["config"][0].get("multiline").is_none());

    let d: Describe = serde_json::from_str(
        r#"{"id":"x","name":"X","version":"1","contract":1,"media":true,
            "sources":["fake.test"],
            "config":[{"key":"c","label":"C","kind":"secret","multiline":true}]}"#,
    )
    .expect("parses");
    assert!(d.media);
    assert_eq!(d.sources, ["fake.test"]);
    assert!(d.config[0].multiline);
}

#[test]
fn describe_default_contract() {
    let d = Describe::default();
    assert_eq!(d.contract, CONTRACT_MAJOR);
    assert_eq!(d.config_version, 0);
    assert!(d.config.is_empty() && !d.media && d.sources.is_empty());
    let d = Describe {
        id: "demo".to_owned(),
        name: "Demo".to_owned(),
        version: "1.0.0".to_owned(),
        ..Describe::default()
    };
    assert_eq!(validate_describe(&d), Ok(()));
    assert_eq!(FieldKind::default(), FieldKind::Text);
    let f = ConfigField::default();
    assert!(!f.multiline && !f.required && f.options.is_empty());
}
