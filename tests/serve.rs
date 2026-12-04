//! SDK test 2 (`serve_io` with the fake) and the `serve_io` half of test 7.

use std::sync::{Arc, Mutex};

use rpodder_provider_sdk::{
    Config, Describe, Media, MediaRequest, Provider, ProviderEpisode, ProviderError,
    ProviderPodcast, serve_io,
};
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf, duplex,
};
use tokio::task::JoinHandle;

struct Client {
    writer: WriteHalf<DuplexStream>,
    reader: BufReader<ReadHalf<DuplexStream>>,
    server: JoinHandle<std::io::Result<()>>,
}

impl Client {
    fn start<P: Provider>(provider: P) -> Self {
        let (client, server) = duplex(1 << 20);
        let (server_read, server_write) = tokio::io::split(server);
        let server = tokio::spawn(serve_io(
            provider,
            BufReader::new(server_read),
            server_write,
        ));
        let (reader, writer) = tokio::io::split(client);
        Self {
            writer,
            reader: BufReader::new(reader),
            server,
        }
    }

    async fn send(&mut self, line: &str) {
        self.writer
            .write_all(format!("{line}\n").as_bytes())
            .await
            .expect("write");
    }

    async fn recv(&mut self) -> Value {
        let mut line = String::new();
        let read = self.reader.read_line(&mut line).await.expect("read");
        assert!(read > 0, "unexpected EOF");
        serde_json::from_str(&line).expect("a JSON reply")
    }

    async fn call(&mut self, id: u64, method: &str, params: Value) -> Value {
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.send(&request.to_string()).await;
        let reply = self.recv().await;
        assert_eq!(reply["id"], json!(id), "{reply}");
        assert_eq!(reply["jsonrpc"], json!("2.0"));
        reply
    }

    async fn finish(mut self) {
        self.writer.shutdown().await.expect("close");
        drop(self.writer);
        let served = self.server.await.expect("server task");
        assert!(served.is_ok(), "EOF ends serve_io with Ok");
    }
}

#[cfg(feature = "fake")]
fn ids(reply: &Value) -> Vec<String> {
    reply["result"]
        .as_array()
        .expect("an array result")
        .iter()
        .map(|item| item["id"].as_str().expect("an id").to_owned())
        .collect()
}

#[cfg(feature = "fake")]
#[tokio::test]
async fn sdk_02_serve_io_with_the_fake() {
    use rpodder_provider_sdk::FakeProvider;

    let mut client = Client::start(FakeProvider::default());
    let config = json!({"token": "t"});

    let reply = client.call(1, "describe", json!({})).await;
    assert_eq!(reply["result"]["id"], json!("fake"));

    let reply = client.call(2, "check", json!({"config": config})).await;
    assert_eq!(reply["result"], json!({}));

    let reply = client.call(3, "podcasts", json!({"config": config})).await;
    assert_eq!(ids(&reply), ["p1", "p2"]);

    let reply = client
        .call(
            4,
            "episodes",
            json!({"config": config, "podcast": "p1", "since": null}),
        )
        .await;
    assert_eq!(ids(&reply), ["e3", "e2", "e1"]);

    let reply = client
        .call(
            5,
            "episodes",
            json!({"config": config, "podcast": "p1", "since": "2026-01-02T07:00:00+01:00"}),
        )
        .await;
    assert_eq!(ids(&reply), ["e3", "e2"], "since is RFC 3339, any offset");

    let media = |podcast: &str, episode: &str| json!({"config": config, "podcast": podcast, "episode": episode, "dest": "/tmp/x"});
    let reply = client.call(6, "media", media("p1", "e1")).await;
    assert_eq!(reply["result"]["kind"], json!("url"));
    assert_eq!(
        reply["result"]["url"],
        json!("https://media.test/p1/e1.mp3")
    );
    let reply = client.call(7, "media", media("p2", "e3")).await;
    assert_eq!(reply["error"]["code"], json!(-32000));
    assert_eq!(reply["error"]["data"]["kind"], json!("unsupported"));

    let reply = client.call(8, "nope", json!({})).await;
    assert_eq!(reply["error"]["code"], json!(-32601));

    client.send("this is not json").await;
    let reply = client.recv().await;
    assert_eq!(reply["error"]["code"], json!(-32700));
    assert_eq!(reply["id"], Value::Null);
    let reply = client.call(9, "describe", json!({})).await;
    assert_eq!(reply["result"]["id"], json!("fake"), "still served");

    client
        .send(r#"{"jsonrpc":"2.0","method":"check","params":{"config":{}}}"#)
        .await;
    let reply = client.call(10, "describe", json!({})).await;
    assert!(
        reply.get("result").is_some(),
        "the notification got no reply"
    );

    let reply = client
        .call(11, "episodes", json!({"config": config, "since": null}))
        .await;
    assert_eq!(reply["error"]["code"], json!(-32602));
    let reply = client.call(12, "check", json!({})).await;
    assert_eq!(reply["error"]["code"], json!(-32602));
    let reply = client.call(14, "check", json!({"config": "tok-999"})).await;
    assert_eq!(reply["error"]["code"], json!(-32602));
    assert_eq!(
        reply["error"]["message"],
        json!("invalid params"),
        "serde would quote tok-999"
    );

    let reply = client
        .call(
            13,
            "check",
            json!({"config": {"token": "t", "fail": "auth"}}),
        )
        .await;
    assert_eq!(reply["error"]["code"], json!(-32000));
    assert_eq!(reply["error"]["data"]["kind"], json!("auth"));
    assert_eq!(reply["error"]["message"], json!("fake auth failure"));

    client.finish().await;
}

/// The id is echoed as sent, whatever its JSON type.
#[cfg(feature = "fake")]
#[tokio::test]
async fn serve_io_echoes_any_id_and_refuses_non_requests() {
    use rpodder_provider_sdk::FakeProvider;

    let mut client = Client::start(FakeProvider::default());
    client
        .send(r#"{"jsonrpc":"2.0","id":"abc","method":"describe"}"#)
        .await;
    let reply = client.recv().await;
    assert_eq!(reply["id"], json!("abc"));
    assert_eq!(
        reply["result"]["id"],
        json!("fake"),
        "params may be left out"
    );

    client.send("[1,2]").await;
    let reply = client.recv().await;
    assert_eq!(reply["error"]["code"], json!(-32600));

    client.send(r#"{"jsonrpc":"2.0","id":4}"#).await;
    let reply = client.recv().await;
    assert_eq!(reply["id"], json!(4));
    assert_eq!(reply["error"]["code"], json!(-32600));

    client.finish().await;
}

struct CrashingCheck;

#[async_trait::async_trait]
impl Provider for CrashingCheck {
    fn describe(&self) -> Describe {
        Describe {
            id: "crashing".to_owned(),
            name: "Crashing".to_owned(),
            version: "1".to_owned(),
            contract: 1,
            config_version: 0,
            config: Vec::new(),
            ..Describe::default()
        }
    }

    async fn check(&self, _config: &Config) -> Result<(), ProviderError> {
        Err(ProviderError::Crashed("x".to_owned()))
    }

    async fn podcasts(&self, _config: &Config) -> Result<Vec<ProviderPodcast>, ProviderError> {
        Err(ProviderError::Timeout)
    }

    async fn episodes(
        &self,
        _config: &Config,
        _podcast: &str,
        _since: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<Vec<ProviderEpisode>, ProviderError> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn sdk_07_serve_io_sends_host_only_errors_as_internal() {
    let mut client = Client::start(CrashingCheck);

    let reply = client.call(1, "check", json!({"config": {}})).await;
    assert_eq!(reply["error"]["code"], json!(-32000));
    assert_eq!(reply["error"]["data"]["kind"], json!("internal"));
    assert_eq!(reply["error"]["message"], json!("x"));

    let reply = client.call(2, "podcasts", json!({"config": {}})).await;
    assert_eq!(reply["error"]["data"]["kind"], json!("internal"));

    let reply = client
        .call(
            3,
            "media",
            json!({"config": {}, "podcast": "p", "episode": "e", "dest": "/d"}),
        )
        .await;
    assert_eq!(
        reply["error"]["data"]["kind"],
        json!("unsupported"),
        "the default media()"
    );

    client.finish().await;
}

#[cfg(feature = "fake")]
#[tokio::test]
async fn resolve_round_trip() {
    use rpodder_provider_sdk::FakeProvider;

    let mut client = Client::start(FakeProvider::default().with_sources(&["fake.test"]));
    let config = json!({"token": "t"});

    let reply = client.call(1, "describe", json!({})).await;
    assert_eq!(reply["result"]["sources"], json!(["fake.test"]));

    let reply = client
        .call(
            2,
            "resolve",
            json!({"config": config, "url": "https://fake.test/abc"}),
        )
        .await;
    assert_eq!(reply["result"]["id"], json!("abc"));
    assert_eq!(reply["result"]["title"], json!("Fake abc"));
    assert_eq!(reply["result"]["link"], json!("https://fake.test/abc"));

    let reply = client
        .call(
            3,
            "resolve",
            json!({"config": config, "url": "https://other.test/abc"}),
        )
        .await;
    assert_eq!(reply["error"]["code"], json!(-32000));
    assert_eq!(reply["error"]["data"]["kind"], json!("bad_request"));

    let reply = client.call(4, "resolve", json!({"config": config})).await;
    assert_eq!(reply["error"]["code"], json!(-32602), "url is required");
    client.finish().await;

    let mut client = Client::start(FakeProvider::default());
    let reply = client.call(1, "describe", json!({})).await;
    assert!(
        reply["result"].get("sources").is_none(),
        "no sources, no key: {reply}"
    );
    let reply = client
        .call(
            2,
            "resolve",
            json!({"config": config, "url": "https://fake.test/abc"}),
        )
        .await;
    assert_eq!(
        reply["error"]["data"]["kind"],
        json!("unsupported"),
        "the default resolve()"
    );
    client.finish().await;
}

/// Records every `MediaRequest` it gets.
#[derive(Clone, Default)]
struct RecordingMedia {
    requests: Arc<Mutex<Vec<MediaRequest>>>,
}

#[async_trait::async_trait]
impl Provider for RecordingMedia {
    fn describe(&self) -> Describe {
        Describe {
            id: "recording".to_owned(),
            name: "Recording".to_owned(),
            version: "1".to_owned(),
            media: true,
            ..Describe::default()
        }
    }

    async fn check(&self, _config: &Config) -> Result<(), ProviderError> {
        Ok(())
    }

    async fn podcasts(&self, _config: &Config) -> Result<Vec<ProviderPodcast>, ProviderError> {
        Ok(Vec::new())
    }

    async fn episodes(
        &self,
        _config: &Config,
        _podcast: &str,
        _since: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<Vec<ProviderEpisode>, ProviderError> {
        Ok(Vec::new())
    }

    async fn media(
        &self,
        _config: &Config,
        request: &MediaRequest,
    ) -> Result<Media, ProviderError> {
        self.requests
            .lock()
            .expect("requests lock")
            .push(request.clone());
        Ok(Media::File {
            mime: "audio/mp4".to_owned(),
            size: 1,
        })
    }
}

#[tokio::test]
async fn media_params_carry_limits() {
    let provider = RecordingMedia::default();
    let requests = Arc::clone(&provider.requests);
    let mut client = Client::start(provider);

    let reply = client.call(1, "describe", json!({})).await;
    assert_eq!(reply["result"]["media"], json!(true));

    let reply = client
        .call(
            2,
            "media",
            json!({"config": {}, "podcast": "p", "episode": "e", "dest": "/d/f",
                   "max_bytes": 1000, "max_rate": 250}),
        )
        .await;
    assert_eq!(
        reply["result"],
        json!({"kind": "file", "mime": "audio/mp4", "size": 1})
    );
    let reply = client
        .call(
            3,
            "media",
            json!({"config": {}, "podcast": "p", "episode": "e", "dest": "/d/g"}),
        )
        .await;
    assert!(
        reply.get("result").is_some(),
        "limits are optional: {reply}"
    );
    client.finish().await;

    let requests = requests.lock().expect("requests lock").clone();
    assert_eq!(
        requests,
        [
            MediaRequest {
                podcast: "p".to_owned(),
                episode: "e".to_owned(),
                dest: "/d/f".into(),
                max_bytes: Some(1000),
                max_rate: Some(250),
            },
            MediaRequest {
                podcast: "p".to_owned(),
                episode: "e".to_owned(),
                dest: "/d/g".into(),
                max_bytes: None,
                max_rate: None,
            },
        ]
    );
}
