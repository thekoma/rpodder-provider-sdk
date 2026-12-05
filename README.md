# rpodder-provider-sdk

The contract between [rpodder](https://github.com/thekoma/rpodder) and its provider plugins.

A provider turns a service that publishes podcasts behind a login into podcasts and episodes. rpodder stores them and serves each one as an RSS feed to the users the admin allows.

A plugin is either compiled into rpodder or an executable file in rpodder's providers directory. rpodder starts the executable and talks to it over stdin and stdout, so adding a plugin needs no rebuild of rpodder.

| Feature | What it adds |
|---|---|
| none | The types, the `Provider` trait, `validate_value`, `validate_describe`, and `serve_io` and `run` for the plugin side |
| `host` | `ProcessProvider`: rpodder's side, which spawns a plugin file and implements `Provider` over its pipes. Unix only |
| `fake` | `FakeProvider` and the `rpodder-provider-fake` binary, for tests |

## Writing a plugin

```toml
[dependencies]
rpodder-provider-sdk = { git = "https://github.com/thekoma/rpodder-provider-sdk", tag = "v0.3.0" }
async-trait = "0.1"
chrono = { version = "0.4", features = ["serde"] }
```

```rust,no_run
use rpodder_provider_sdk::{
    CONTRACT_MAJOR, Config, ConfigField, Describe, FieldKind, Provider, ProviderEpisode,
    ProviderError, ProviderPodcast, run,
};

struct Example;

#[async_trait::async_trait]
impl Provider for Example {
    fn describe(&self) -> Describe {
        Describe {
            id: "example".into(),
            name: "Example".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            contract: CONTRACT_MAJOR,
            config_version: 1,
            config: vec![ConfigField {
                key: "api_key".into(),
                label: "API key".into(),
                kind: FieldKind::Secret,
                required: true,
                help: None,
                default: None,
                ..ConfigField::default()
            }],
            ..Describe::default()
        }
    }

    async fn check(&self, config: &Config) -> Result<(), ProviderError> {
        let _key = config.str("api_key").ok_or(ProviderError::Auth("no key".into()))?;
        Ok(())
    }

    async fn podcasts(&self, _config: &Config) -> Result<Vec<ProviderPodcast>, ProviderError> {
        Ok(vec![])
    }

    async fn episodes(
        &self,
        _config: &Config,
        _podcast: &str,
        _since: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<Vec<ProviderEpisode>, ProviderError> {
        Ok(vec![])
    }
}

fn main() {
    run(Example)
}
```

`run` builds a current-thread tokio runtime, serves stdin and stdout, and exits 0 at EOF or 1 on an I/O error. `serve_io` is the same loop over any reader and writer, which is how to test a plugin without a process.

## The contract

`CONTRACT_MAJOR` is 1. rpodder refuses a plugin whose `describe.contract` is another number.

| Call | Answer | Notes |
|---|---|---|
| `describe()` | `Describe` | Id, name, version, contract, and the settings the plugin needs |
| `check(config)` | `()` | Ok when the credentials work |
| `podcasts(config)` | `Vec<ProviderPodcast>` | Every podcast the account can see |
| `episodes(config, podcast, since)` | `Vec<ProviderEpisode>` | Released at or after `since` (all when None), newest first |
| `media(config, request)` | `Media` | Optional; the default answers `Unsupported`. See "Media files and resolve" |
| `resolve(config, url)` | `ProviderPodcast` | Optional; the default answers `Unsupported`. Called only for hosts in `describe.sources` |

Every call except `describe` carries the whole configuration. A plugin has no configure step, and a restarted plugin has no state to rebuild.

**Ids.**
- `Describe.id` matches `^[a-z0-9][a-z0-9-]{0,31}$`; `install` and `github-token` are reserved. `name` and `version` are not blank. Use semver for `version`.
- A podcast id is stable and unique within the provider: 1 to 128 characters, no control characters, not `.` or `..`.
- An episode id is stable and unique within its podcast.
- rpodder identifies an episode by its `media` URL. That URL must be public and must not change, or rpodder stores the episode a second time. An episode without `media` is skipped, unless the plugin sets `describe.media` (see "Media files and resolve").

**Episodes.** rpodder stores every episode `episodes` returns, including those without `released`, and does not filter by `since` again.

### Settings

`describe.config` is a list of fields. rpodder renders it as a form in its admin page and stores the values. Bump `config_version` whenever the list changes shape.

| `kind` | JSON value | Rules | Form control |
|---|---|---|---|
| `text` | string | at most 2048 characters; required: not blank | text input |
| `secret` | string | at most 4096 characters, or 65 536 with `multiline` (newlines allowed); required: not empty | password input, or a multi-line input with `multiline` |
| `number` | number | finite | number input |
| `bool` | bool | none | checkbox |
| `select` | string | one of `options[].value` | select |
| `text_list` | array of strings | at most 500 items, each 1 to 2048 characters after trimming; required: at least one item | one item per line |

Each `key` matches `^[a-z0-9_]{1,32}$` and is unique. Only a `select` has `options`, and it needs at least one. Only a `secret` can set `multiline` (for a pasted file, such as a cookies.txt). A `default` must be valid for its kind; a `secret` has none. `validate_describe` checks all of this, and `validate_value` checks one value; call both from your tests.

When the schema changes, rpodder keeps stored values that still fit, drops removed keys, fills new fields from their default, and disables the plugin when a new required field has no value. A renamed key loses its value.

`Config` reads values with `str`, `f64`, `bool` and `list`. Its `Debug` output lists the keys only, never the values.

### Errors

| `ProviderError` | `kind()` | Meaning for rpodder's sync |
|---|---|---|
| `Unsupported` | `unsupported` | The call is not implemented |
| `Auth(text)` | `auth` | Credentials rejected. rpodder stops calling the plugin, `media` and `resolve` included, until the admin saves the settings or presses Sync now |
| `Limited(text)` | `limited` | Rate limited. The cycle ends; the next one tries again |
| `Blocked(text)` | `blocked` | The service refuses the client. The cycle ends |
| `BadRequest(text)` | `bad_request` | This request is wrong (an unknown podcast, say). The sync goes on with the next podcast |
| `Internal(text)` | `internal` | Anything else. The sync goes on |
| `Timeout`, `Crashed(text)`, `Incompatible(text)` | | Set by the host only. A plugin that returns one sends it as `internal` |

`detail()` is the inner text, which rpodder shows to the admin. Keep it short, and never put a credential, a token or a private URL in it.

Since `Auth` stops the whole plugin, `media` and `resolve` answer it only when the service refuses the account's credentials as a whole (for example, rejected cookies). A single item that is members-only, age-restricted, private or removed is `BadRequest`.

### Media files and resolve

A plugin whose episodes have no public audio URL sets `describe.media = true` and lists them with `media: None`. rpodder then gives each one a stable URL of its own, downloads the audio through `media()` into its episode cache, and serves it from there.

- `media(config, request)` gets a `MediaRequest`: `podcast` and `episode` (the ids), `dest` (an absolute path where the file goes), `max_bytes` and `max_rate` (bytes per second), both optional.
- Write the audio to `dest` and answer `Media::File { mime, size }`, where `size` is the number of bytes written and `mime` an `audio/*` type. rpodder refuses anything else for these episodes.
- When the file would be larger than `max_bytes`, answer `BadRequest("too large")` instead of writing more. rpodder also stops a plugin that writes past it.
- Download no faster than `max_rate` when it is set.
- Set the episode's `mimetype` to the type `media()` will answer (`audio/mp4`, `audio/webm`…): the feed's enclosure type comes from it.

A plugin that adds podcasts from pages users paste lists the hosts in `describe.sources`: lowercase host names, no scheme, port or path, at most 16, matched exactly, so list every variant (`www.youtube.com`, `youtube.com`, `m.youtube.com`, `youtu.be`). rpodder calls `resolve(config, url)` with the pasted address of such a host; answer the podcast, or `BadRequest` when the address is not one the plugin can add.

### Icon

`describe.icon` is optional: a square PNG or WebP of at most 16 KiB (`ICON_MAX_BYTES`), as a data URI (`data:image/png;base64,…` or `data:image/webp;base64,…`, standard padded base64, no whitespace). rpodder shows it beside the plugin's name and after the titles of its podcasts, in a box of 16 to 32 pixels; 64×64 is a good size. Without it, rpodder draws the first letter of the name.

Build the string with `icon_data_uri("image/png", include_bytes!("../assets/icon.png"))`, and check it in a test with `parse_icon`, which is what rpodder runs: a refused icon is ignored, with a warning in rpodder's log, and the plugin still loads. Draw your own mark; do not ship a third party's logo without the right to.

### Additive changes within contract 1

The contract stays 1 as long as every change is optional on the wire:

- A new optional field of `Describe` or `ConfigField` uses `#[serde(default)]`, and is left out when unused, so the other side sees what it knows. `Describe` has no `deny_unknown_fields`, so an older host ignores new keys.
- A new method is answered `-32601` by plugins that predate it, which hosts read as `Unsupported`.
- Build `Describe`, `ConfigField`, `ProviderPodcast`, `ProviderEpisode` and `MediaRequest` with `..Default::default()`, so that new fields do not break your code. `Describe::default()` has `contract` set to `CONTRACT_MAJOR`.

## Rules for plugin authors

- **`check` must reuse a cached login.** rpodder calls `check` at every sync cycle, every 30 minutes. A plugin that logs in each time can get the account locked. Cache the session, and log in again only when the cached one is refused or the configured credentials changed.
- **stdout belongs to the protocol.** Write nothing else there. Log to stderr.
- **Never print credentials, tokens or private URLs**, not even on stderr. rpodder logs each stderr line at `info` (target `rpodder::provider`, field `plugin=<file name>`), cut to 1000 bytes.
- **Keep ids and media URLs stable** across releases (see "Ids").
- **Return episodes newest first** and honour `since`.
- **Expect concurrent processes.** `media` and `resolve` run in their own processes, possibly at the same time as the main process and each other, in the same work dir. Use unique names for temporary files, and install shared files (such as a downloaded tool) atomically: write them under a unique temporary name, then rename into place; use a file that is already there as it is.

## The protocol

Newline-delimited JSON-RPC 2.0 over the child's stdin and stdout, one call at a time.

- **Framing.** One JSON object per line, UTF-8, at most 64 MiB. A longer reply makes rpodder kill the plugin. A longer request is discarded by `serve_io` and answered with `-32700`.
- **Request.** `{"jsonrpc":"2.0","id":<u64>,"method":<m>,"params":<p>}`. rpodder waits for the reply with the same id.

| method | params | result |
|---|---|---|
| `describe` | `{}` | `Describe` |
| `check` | `{"config":{…}}` | `{}` (any value is accepted) |
| `podcasts` | `{"config":{…}}` | array of `ProviderPodcast` |
| `episodes` | `{"config":{…},"podcast":"<id>","since":"<RFC 3339>"\|null}` | array of `ProviderEpisode` |
| `media` | `{"config":{…},"podcast":"…","episode":"…","dest":"/abs/path","max_bytes"?:n,"max_rate"?:n}` | `Media`, e.g. `{"kind":"file","mime":"audio/mp4","size":123}` or `{"kind":"url","url":"…","expires_at":null}` |
| `resolve` | `{"config":{…},"url":"https://…"}` | `ProviderPodcast` |

- **Errors.** `{"jsonrpc":"2.0","id":n,"error":{"code":-32000,"message":<detail()>,"data":{"kind":<kind()>}}}`. An unknown method is `-32601`, which rpodder reads as `Unsupported`. Any other code, or a missing or unknown kind, is read as `Internal(message)`.
- **What `serve_io` does with bad input.** A line that is not JSON gets `{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"parse error"}}`. JSON that is not a request object gets `-32600`. A request without `id` is a notification: it is not run and gets no reply. Params that do not deserialize get `-32602` with the fixed message `invalid params`, since serde's text can quote a config value. `jsonrpc` is not checked. Serving goes on after each of these, and EOF ends it.

A plugin written in another language only has to follow this section and the rules above.

## The runtime environment

rpodder starts each plugin file once at startup and keeps it running. `media` and `resolve` run instead in a fresh process of the same file, one per call, with the same environment and work directory, and their own timeouts; dropping such a call kills its process group.

- **A cleared environment.** The child gets `PATH=/usr/local/bin:/usr/bin:/bin`, `LANG=C.UTF-8`, and `HOME` and `TMPDIR` set to its work directory. rpodder also copies these from its own environment when they are set, so a plugin reaches the network the way rpodder does: `HTTP_PROXY`, `HTTPS_PROXY`, `NO_PROXY`, `http_proxy`, `https_proxy`, `no_proxy`, `SSL_CERT_FILE`, `SSL_CERT_DIR` and `TZ`. Nothing else crosses: the database URL, S3 keys and OAuth secrets never reach a plugin.
- **A work directory.** The cwd, `HOME` and `TMPDIR` are `<providers dir>/.state/<file name>`, an absolute path, created with mode 0700. Keep caches there.
- **A process group.** The plugin leads its own process group. When rpodder kills it, it kills the whole group with `SIGKILL`, so children the plugin started die with it.
- **Timeouts.** `describe` has 10 s, every other call 300 s. A timeout, a reply that does not parse, a reply with another id, or EOF kills the plugin, and the next call starts it again with `describe` first. rpodder's error texts never quote the plugin's output.
- **Version check.** If the file answers another `version` when it is started again, rpodder refuses it until it restarts or the admin presses Update, so the configuration is always checked against the new schema.
- **Not a sandbox.** A plugin runs as rpodder's OS user and can read what rpodder can read, the database file included. The cleared environment prevents casual leaks; it does not contain a hostile plugin.

## Releasing a plugin

rpodder installs a plugin from the latest GitHub release of a repository `owner/NAME` that the admin names.

- The release carries one binary per platform, named `NAME-{os}-{arch}`, where `{os}` and `{arch}` are Rust's `std::env::consts::OS` and `ARCH`. For example: `rpodder-provider-example-linux-x86_64` and `rpodder-provider-example-linux-aarch64`.
- Link the binaries statically (musl), since the rpodder image is `debian:bookworm-slim` on amd64 and arm64. `cargo zigbuild --release --target x86_64-unknown-linux-musl` (and `aarch64-unknown-linux-musl`) does it.
- At most 100 MiB per asset.
- rpodder checks the download against the SHA-256 digest that GitHub publishes for every asset uploaded since June 2025. An asset uploaded before then has no digest and is refused; upload it again. The digest proves the transfer is intact. It does not prove who built the binary.

## Testing

With the `fake` feature, `FakeProvider` answers fixed data:

- two podcasts, `p1` (`"Fake <One>"`, every optional field set) and `p2` (`"Fake Two"`);
- three episodes each, `e3`, `e2`, `e1`, released 2026-01-03, -02 and -01 at 06:00 UTC; `p2/e3` has no media URL.

Its settings steer it: `token` (secret, required); `fail` (`none`, `auth`, `limited`, `bad_request`, `crash` or `hang`) makes `check`, `podcasts`, `episodes` and `media` fail; `fail_podcast` limits `fail` to the `episodes` and `media` of that podcast; `title_suffix` is appended to every episode title. The builders `with_schema`, `with_contract`, `with_id`, `with_version`, `with_icon`, `with_media_base` and `with_exit_on_crash` change the rest.

- `with_sources(&["fake.test"])` declares those sources and answers `resolve`: `https://fake.test/<id>` (one path segment) is podcast `<id>`, titled `Fake <id>`; any other URL is `BadRequest("not a fake page")`. `episodes` of such a podcast is one episode `<id>-e1`, released 2026-01-01 06:00 UTC, without media.
- `with_file_media(bytes)` sets `describe.media` and answers `media` for every episode without media by writing `bytes` to `dest` (`File`, `audio/mpeg`), or `BadRequest("too large")` when `max_bytes` is smaller.
- `media_calls()` and `episodes_calls()` count the calls, shared by clones.

The `rpodder-provider-fake` binary runs it through `run`. Since its environment is cleared, it reads overrides from `fake-overrides.json` in its working directory: `{"contract"?: u32, "version"?: string, "config_version"?: u32, "sources"?: [string], "file_media"?: string}` (`file_media` is the text written as the file). With `fail=crash` it exits with status 3.

## Development

The crate is built and tested in Docker:

```sh
docker run --rm --init -v "$PWD":/src -w /src \
  -v rpodder-claude-cargo-registry:/usr/local/cargo/registry \
  -v rpodder-provider-sdk-target:/src/target \
  rpodder-rust-tools:bookworm cargo test --all-features
```

`--init` matters: the process tests kill plugin process groups, and the init process reaps the orphans they leave.

## Liability

rpodder never distributes, lists or curates third-party plugins. The admin installs each one from a repository the admin names, after accepting responsibility for it. Whether a plugin may be used with a given service, and with a shared account, is between the admin and that service.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option. Unless you explicitly state otherwise, any contribution you submit for inclusion in this crate, as defined in the Apache-2.0 license, is dual licensed as above, without any additional terms or conditions.
