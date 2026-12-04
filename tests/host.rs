//! SDK tests 8 to 12: `ProcessProvider` against small sh plugins written by
//! each test, plus the cleared environment and the 64 MiB reply limit.
#![cfg(feature = "host")]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rpodder_provider_sdk::{
    Config, Media, MediaRequest, ProcessProvider, ProcessStatus, Provider, ProviderError,
    SpawnOptions, truncate_line,
};

/// Answers every method but `describe` with an empty object.
const ANSWER_EMPTY: &str = r#"printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id""#;

/// A plugin that answers `describe` itself and runs `on_call` for any other
/// request, with the request id in `$id`. `prelude` runs once at start.
fn write_plugin(path: &Path, prelude: &str, on_call: &str) {
    let script = format!(
        r#"#!/bin/sh
{prelude}
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/^{{"jsonrpc":"2.0","id":\([0-9]*\),.*/\1/p')
  case "$line" in
    *'"method":"describe"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"id":"sh","name":"Sh","version":"1.0.0","contract":1}}}}\n' "$id" ;;
    *)
      {on_call} ;;
  esac
done
"#
    );
    std::fs::write(path, script).expect("write plugin");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
}

struct Setup {
    _dir: tempfile::TempDir,
    plugin: PathBuf,
    work: PathBuf,
}

fn setup(prelude: &str, on_call: &str) -> Setup {
    let dir = tempfile::tempdir().expect("temp dir");
    let plugin = dir.path().join("plugin.sh");
    write_plugin(&plugin, prelude, on_call);
    let work = dir.path().join("work");
    Setup {
        _dir: dir,
        plugin,
        work,
    }
}

fn opts(work: &Path, call_timeout: Duration) -> SpawnOptions {
    let mut opts = SpawnOptions::new(work.to_path_buf(), "sh");
    opts.call_timeout = call_timeout;
    opts
}

fn read_pid(path: &Path) -> i32 {
    std::fs::read_to_string(path)
        .expect("pid file")
        .trim()
        .parse()
        .expect("a pid")
}

fn pid_exists(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists; nothing is sent.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Dead means gone or a zombie: killed, but not reaped by its parent yet.
async fn wait_until_dead(pid: i32) {
    for _ in 0..100 {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return;
        };
        let zombie = stat
            .rsplit_once(')')
            .is_some_and(|(_, rest)| rest.trim_start().starts_with('Z'));
        if zombie {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("pid {pid} is still running");
}

fn request(dest: impl Into<PathBuf>) -> MediaRequest {
    MediaRequest {
        podcast: "p".to_owned(),
        episode: "e".to_owned(),
        dest: dest.into(),
        max_bytes: None,
        max_rate: None,
    }
}

fn unique() -> String {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!(
        "{}-{nanos}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

#[tokio::test]
async fn sdk_08_a_timeout_kills_the_whole_process_group() {
    let s = setup("", "sleep 600 & echo $! > child.pid");
    let p = ProcessProvider::spawn(&s.plugin, opts(&s.work, Duration::from_secs(1)))
        .await
        .expect("spawn");
    let result = p.check(&Config::default()).await;
    assert!(matches!(result, Err(ProviderError::Timeout)), "{result:?}");
    assert_eq!(
        p.status(),
        ProcessStatus::Down {
            last_error: "timed out".to_owned()
        }
    );

    let sleep_pid = read_pid(&s.work.join("child.pid"));
    let mut gone = false;
    for _ in 0..50 {
        if !pid_exists(sleep_pid) {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(gone, "the plugin's child {sleep_pid} survived the kill");
}

#[tokio::test]
async fn sdk_08_stderr_is_drained() {
    let on_call = format!(r#"head -c 1048576 /dev/zero | tr '\0' x >&2; {ANSWER_EMPTY}"#);
    let s = setup("echo starting >&2", &on_call);
    let p = ProcessProvider::spawn(&s.plugin, opts(&s.work, Duration::from_secs(20)))
        .await
        .expect("spawn");
    p.check(&Config::default())
        .await
        .expect("answered after 1 MiB of stderr");
    assert_eq!(p.status(), ProcessStatus::Running);
}

#[tokio::test]
async fn sdk_09_an_invalid_reply_is_never_quoted() {
    let s = setup(
        "",
        r#"printf '{"jsonrpc":"2.0","id":%s,"result":{"kind":"tok-123"}}\n' "$id""#,
    );
    let p = ProcessProvider::spawn(&s.plugin, opts(&s.work, Duration::from_secs(5)))
        .await
        .expect("spawn");
    let result = p.media(&Config::default(), &request("/tmp/dest")).await;
    let Err(error) = result else {
        panic!("expected an error, got {result:?}");
    };
    let ProviderError::Crashed(text) = &error else {
        panic!("expected Crashed, got {error:?}");
    };
    assert!(
        text.starts_with("invalid reply from the plugin: "),
        "{text}"
    );
    assert!(!error.to_string().contains("tok-123"), "{error}");
    let ProcessStatus::Down { last_error } = p.status() else {
        panic!("expected Down");
    };
    assert!(!last_error.contains("tok-123"), "{last_error}");
}

#[tokio::test]
async fn sdk_10_a_plugin_that_died_while_idle_is_respawned() {
    let s = setup("echo $$ > self.pid", ANSWER_EMPTY);
    let p = ProcessProvider::spawn(&s.plugin, opts(&s.work, Duration::from_secs(5)))
        .await
        .expect("spawn");
    p.check(&Config::default()).await.expect("first check");

    let pid = read_pid(&s.work.join("self.pid"));
    // SAFETY: SIGKILL to the plugin this test spawned; its pid is unreaped,
    // so it cannot belong to another process.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
    wait_until_dead(pid).await;

    p.check(&Config::default())
        .await
        .expect("respawned, the call goes on");
    assert_eq!(p.status(), ProcessStatus::Running);
    assert_ne!(read_pid(&s.work.join("self.pid")), pid, "a new process");
}

#[tokio::test]
async fn an_abandoned_call_restarts_the_plugin() {
    let on_call = r#"case "$line" in
        *'"method":"check"'*) sleep 600 ;;
        *) printf '{"jsonrpc":"2.0","id":%s,"result":[]}\n' "$id" ;;
      esac"#;
    let s = setup("echo $$ > self.pid", on_call);
    let p = ProcessProvider::spawn(&s.plugin, opts(&s.work, Duration::from_secs(5)))
        .await
        .expect("spawn");
    let pid = read_pid(&s.work.join("self.pid"));

    let abandoned =
        tokio::time::timeout(Duration::from_millis(100), p.check(&Config::default())).await;
    assert!(abandoned.is_err(), "the caller gave up");

    let podcasts = p
        .podcasts(&Config::default())
        .await
        .expect("a fresh plugin");
    assert!(podcasts.is_empty());
    assert_eq!(p.status(), ProcessStatus::Running);
    assert_ne!(read_pid(&s.work.join("self.pid")), pid, "a new process");
}

#[test]
fn sdk_11_truncate_line_cuts_at_a_char_boundary() {
    let line = "é".repeat(750);
    assert_eq!(line.len(), 1500);
    assert_eq!(truncate_line(&line, 1000).len(), 1000);
    assert_eq!(truncate_line(&line, 999).len(), 998);
    assert_eq!(truncate_line("short", 1000), "short");
    assert_eq!(truncate_line("", 0), "");
}

#[tokio::test]
async fn sdk_12_relative_paths_become_absolute() {
    let base = PathBuf::from("target/spawn-rel");
    let name = unique();
    let bin_dir = base.join(format!("{name}-bin"));
    let work = base.join(&name);
    std::fs::create_dir_all(&bin_dir).expect("bin dir");
    let plugin = bin_dir.join("plugin.sh");
    write_plugin(
        &plugin,
        r#"printf '%s\n%s\n' "$HOME" "$TMPDIR" > env.txt"#,
        ANSWER_EMPTY,
    );

    let p = ProcessProvider::spawn(&plugin, SpawnOptions::new(work.clone(), "rel"))
        .await
        .expect("spawn with relative paths");
    let expected = std::env::current_dir().expect("cwd").join(&work);
    let env = std::fs::read_to_string(work.join("env.txt")).expect("env.txt in the work dir");
    assert_eq!(env, format!("{0}\n{0}\n", expected.display()));
    let mode = std::fs::metadata(&work)
        .expect("work dir")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700, "created 0700");

    p.shutdown().await;
    std::fs::remove_dir_all(&work).expect("cleanup");
    std::fs::remove_dir_all(&bin_dir).expect("cleanup");
}

#[tokio::test]
async fn the_environment_is_cleared() {
    let s = setup("env > env-all.txt", ANSWER_EMPTY);
    let p = ProcessProvider::spawn(&s.plugin, opts(&s.work, Duration::from_secs(5)))
        .await
        .expect("spawn");
    let env = std::fs::read_to_string(s.work.join("env-all.txt")).expect("env-all.txt");
    let allowed = [
        "PATH",
        "LANG",
        "HOME",
        "TMPDIR",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "NO_PROXY",
        "http_proxy",
        "https_proxy",
        "no_proxy",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "TZ",
        // set by the shell itself
        "PWD",
        "OLDPWD",
        "SHLVL",
        "_",
    ];
    for line in env.lines() {
        let name = line.split('=').next().unwrap_or_default();
        assert!(allowed.contains(&name), "unexpected variable {name}");
    }
    assert!(
        env.lines()
            .any(|l| l == "PATH=/usr/local/bin:/usr/bin:/bin")
    );
    assert!(env.lines().any(|l| l == "LANG=C.UTF-8"));
    let home = format!("HOME={}", s.work.display());
    assert!(env.lines().any(|l| l == home), "{env}");
    drop(p);
}

#[tokio::test]
async fn a_reply_over_64_mib_is_a_crash() {
    let on_call = r#"head -c 67108865 /dev/zero | tr '\0' x; echo"#;
    let s = setup("", on_call);
    let p = ProcessProvider::spawn(&s.plugin, opts(&s.work, Duration::from_secs(60)))
        .await
        .expect("spawn");
    let result = p.check(&Config::default()).await;
    let Err(ProviderError::Crashed(text)) = &result else {
        panic!("expected Crashed, got {result:?}");
    };
    assert_eq!(text, "invalid reply from the plugin: longer than 64 MiB");
    assert!(matches!(p.status(), ProcessStatus::Down { .. }));
}

#[tokio::test]
async fn spawn_reports_a_missing_file_and_a_silent_plugin() {
    let dir = tempfile::tempdir().expect("temp dir");
    let missing = ProcessProvider::spawn(
        &dir.path().join("nope"),
        opts(&dir.path().join("w"), Duration::from_secs(1)),
    )
    .await;
    assert!(
        matches!(missing, Err(ProviderError::Crashed(_))),
        "{missing:?}"
    );

    let silent = dir.path().join("silent.sh");
    std::fs::write(&silent, "#!/bin/sh\nexit 4\n").expect("write");
    std::fs::set_permissions(&silent, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let exited =
        ProcessProvider::spawn(&silent, opts(&dir.path().join("w"), Duration::from_secs(1))).await;
    let Err(ProviderError::Crashed(text)) = &exited else {
        panic!("expected Crashed, got {exited:?}");
    };
    assert!(text.starts_with("the plugin exited"), "{text}");

    let mut slow = opts(&dir.path().join("w"), Duration::from_secs(1));
    slow.describe_timeout = Duration::from_millis(300);
    let mute = dir.path().join("mute.sh");
    std::fs::write(&mute, "#!/bin/sh\nexec sleep 600\n").expect("write");
    std::fs::set_permissions(&mute, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let timed_out = ProcessProvider::spawn(&mute, slow).await;
    assert!(
        matches!(timed_out, Err(ProviderError::Timeout)),
        "{timed_out:?}"
    );
}

#[tokio::test]
async fn resolve_calls_plugin() {
    let on_call = r#"printf '%s\n' "$line" >> calls.txt
      case "$line" in
        *'"url":"https://sh.test/known"'*)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"id":"known","title":"Known"}}\n' "$id" ;;
        *'"method":"resolve"'*)
          printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"not a page","data":{"kind":"bad_request"}}}\n' "$id" ;;
        *)
          printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"method not found"}}\n' "$id" ;;
      esac"#;
    let s = setup("", on_call);
    let p = ProcessProvider::spawn(&s.plugin, opts(&s.work, Duration::from_secs(5)))
        .await
        .expect("spawn");
    let config = Config(serde_json::Map::from_iter([(
        "token".to_owned(),
        serde_json::json!("t"),
    )]));

    let podcast = p
        .resolve(&config, "https://sh.test/known")
        .await
        .expect("resolved");
    assert_eq!(podcast.id, "known");
    assert_eq!(podcast.title, "Known");

    let refused = p.resolve(&config, "https://sh.test/other").await;
    assert!(
        matches!(&refused, Err(ProviderError::BadRequest(text)) if text == "not a page"),
        "{refused:?}"
    );

    let calls = std::fs::read_to_string(s.work.join("calls.txt")).expect("calls.txt");
    let first = calls.lines().next().expect("one call");
    let request: serde_json::Value = serde_json::from_str(first).expect("JSON");
    assert_eq!(request["method"], "resolve");
    assert_eq!(
        request["params"],
        serde_json::json!({"config": {"token": "t"}, "url": "https://sh.test/known"})
    );
    assert_eq!(p.status(), ProcessStatus::Running);
}

/// A plugin built before `resolve` answers -32601, which is `Unsupported`.
#[tokio::test]
async fn resolve_of_an_older_plugin_is_unsupported() {
    let on_call = r#"printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"method not found"}}\n' "$id""#;
    let s = setup("", on_call);
    let p = ProcessProvider::spawn(&s.plugin, opts(&s.work, Duration::from_secs(5)))
        .await
        .expect("spawn");
    let result = p.resolve(&Config::default(), "https://sh.test/x").await;
    assert!(
        matches!(result, Err(ProviderError::Unsupported)),
        "{result:?}"
    );
    assert_eq!(p.status(), ProcessStatus::Running);
}

#[tokio::test]
async fn media_file_written_to_dest() {
    let on_call = r#"printf '%s\n' "$line" >> calls.txt
      dest=$(printf '%s\n' "$line" | sed -n 's/.*"dest":"\([^"]*\)".*/\1/p')
      printf 'audio' > "$dest"
      printf '{"jsonrpc":"2.0","id":%s,"result":{"kind":"file","mime":"audio/mp4","size":5}}\n' "$id""#;
    let s = setup("", on_call);
    let p = ProcessProvider::spawn(&s.plugin, opts(&s.work, Duration::from_secs(5)))
        .await
        .expect("spawn");
    let out = tempfile::tempdir().expect("out dir");

    let dest = out.path().join("e.m4a");
    let limited = MediaRequest {
        max_bytes: Some(1000),
        max_rate: Some(250),
        ..request(&dest)
    };
    let media = p.media(&Config::default(), &limited).await.expect("media");
    assert_eq!(
        media,
        Media::File {
            mime: "audio/mp4".to_owned(),
            size: 5
        }
    );
    assert_eq!(std::fs::read(&dest).expect("the file"), b"audio");

    let plain = out.path().join("plain.m4a");
    p.media(&Config::default(), &request(&plain))
        .await
        .expect("media without limits");
    assert_eq!(std::fs::read(&plain).expect("the file"), b"audio");

    let calls = std::fs::read_to_string(s.work.join("calls.txt")).expect("calls.txt");
    let calls: Vec<serde_json::Value> = calls
        .lines()
        .map(|l| serde_json::from_str(l).expect("JSON"))
        .collect();
    assert_eq!(calls[0]["method"], "media");
    assert_eq!(
        calls[0]["params"],
        serde_json::json!({"config": {}, "podcast": "p", "episode": "e",
            "dest": dest.to_str().expect("utf-8 path"), "max_bytes": 1000, "max_rate": 250})
    );
    assert_eq!(
        calls[1]["params"],
        serde_json::json!({"config": {}, "podcast": "p", "episode": "e",
            "dest": plain.to_str().expect("utf-8 path")}),
        "no limit, no key: a 0.1.0 plugin sees the request it knows"
    );
}

#[tokio::test]
async fn drop_kills_process_group() {
    let on_call = format!("sleep 600 & echo $! > child.pid; {ANSWER_EMPTY}");
    let s = setup("echo $$ > self.pid", &on_call);
    let p = ProcessProvider::spawn(&s.plugin, opts(&s.work, Duration::from_secs(5)))
        .await
        .expect("spawn");
    p.check(&Config::default()).await.expect("check");
    let plugin_pid = read_pid(&s.work.join("self.pid"));
    let sleep_pid = read_pid(&s.work.join("child.pid"));
    assert!(pid_exists(sleep_pid), "the plugin's child runs");

    drop(p);

    wait_until_dead(sleep_pid).await;
    wait_until_dead(plugin_pid).await;
}
