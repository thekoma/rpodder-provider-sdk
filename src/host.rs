//! rpodder's side of the pipe: one child process per external plugin.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Mutex as StdMutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::de::{DeserializeOwned, IgnoredAny};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

use crate::protocol::{LineRead, MAX_LINE_BYTES, Overflow, error_from_reply, read_line};
use crate::{
    CONTRACT_MAJOR, Config, Describe, Media, MediaRequest, Provider, ProviderEpisode,
    ProviderError, ProviderPodcast, validate_describe,
};

const DEFAULT_DESCRIBE_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(300);
const CHILD_PATH: &str = "/usr/local/bin:/usr/bin:/bin";
const CHILD_LANG: &str = "C.UTF-8";
/// Copied from rpodder's environment when set, so a plugin can reach the
/// network the way rpodder does. Nothing else crosses: no database URL, S3
/// key or OAuth secret.
const PASSED_THROUGH: [&str; 9] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "TZ",
];
/// A file that was just written and made executable can be busy for a moment,
/// when another thread forked while its write descriptor was open.
const SPAWN_RETRIES: u32 = 5;
const SPAWN_RETRY_DELAY: Duration = Duration::from_millis(20);
/// SIGKILL is not ignorable, so this only bounds a child stuck in the kernel.
const REAP_TIMEOUT: Duration = Duration::from_secs(5);
const STDERR_LINE_BYTES: usize = 1000;
/// More than the cut, so that lossy UTF-8 decoding of a split character
/// never leaves the logged line shorter than the cut needs.
const STDERR_READ_BYTES: usize = 4096;
const STDOUT_BUFFER_BYTES: usize = 64 * 1024;
const LOG_TARGET: &str = "rpodder::provider";

/// How to start a plugin file.
#[derive(Clone, Debug)]
pub struct SpawnOptions {
    /// The child's cwd, `HOME` and `TMPDIR`; created 0700 if missing.
    /// `spawn` makes it and the program path absolute first.
    pub work_dir: PathBuf,
    /// Log field, e.g. the file name.
    pub label: String,
    /// Default 10 s.
    pub describe_timeout: Duration,
    /// Default 300 s, every other call.
    pub call_timeout: Duration,
}

impl SpawnOptions {
    pub fn new(work_dir: PathBuf, label: impl Into<String>) -> Self {
        Self {
            work_dir,
            label: label.into(),
            describe_timeout: DEFAULT_DESCRIBE_TIMEOUT,
            call_timeout: DEFAULT_CALL_TIMEOUT,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ProcessStatus {
    Running,
    Down { last_error: String },
}

/// A plugin executable behind the [`Provider`] trait.
///
/// One call at a time: the child sits behind a mutex. A child that died or
/// failed is started again, `describe` first, by the next call.
pub struct ProcessProvider {
    path: PathBuf,
    opts: SpawnOptions,
    describe: Describe,
    child: Mutex<Option<Running>>,
    status: StdMutex<ProcessStatus>,
}

impl fmt::Debug for ProcessProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProcessProvider")
            .field("path", &self.path)
            .field("label", &self.opts.label)
            .field("id", &self.describe.id)
            .field("version", &self.describe.version)
            .finish_non_exhaustive()
    }
}

impl ProcessProvider {
    /// Spawns the file and runs `describe`. Err(Incompatible) when
    /// `contract != CONTRACT_MAJOR` or `validate_describe` fails; Err(Crashed)
    /// or Err(Timeout) otherwise.
    pub async fn spawn(path: &Path, mut opts: SpawnOptions) -> Result<Self, ProviderError> {
        // Absolute first: a relative program path would be resolved against
        // the child's new cwd, and a relative HOME against itself.
        let path = std::path::absolute(path)
            .map_err(|e| ProviderError::Crashed(format!("cannot resolve the plugin path: {e}")))?;
        opts.work_dir = std::path::absolute(&opts.work_dir)
            .map_err(|e| ProviderError::Crashed(format!("cannot resolve the work dir: {e}")))?;
        create_work_dir(&opts.work_dir)?;
        let (running, describe) = start_described(&path, &opts).await?;
        let problem = if describe.contract == CONTRACT_MAJOR {
            validate_describe(&describe).err()
        } else {
            Some(format!(
                "contract {} (this host speaks {CONTRACT_MAJOR})",
                describe.contract
            ))
        };
        if let Some(problem) = problem {
            running.kill().await;
            return Err(ProviderError::Incompatible(problem));
        }
        Ok(Self {
            path,
            opts,
            describe,
            child: Mutex::new(Some(running)),
            status: StdMutex::new(ProcessStatus::Running),
        })
    }

    pub fn status(&self) -> ProcessStatus {
        self.status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Kills the child; the next call respawns it. It takes the call mutex,
    /// so it waits for a call in flight.
    pub async fn shutdown(&self) {
        let mut slot = self.child.lock().await;
        if let Some(running) = slot.take() {
            running.kill().await;
        }
        self.set_status(ProcessStatus::Down {
            last_error: "shut down".to_owned(),
        });
    }

    fn set_status(&self, status: ProcessStatus) {
        *self.status.lock().unwrap_or_else(PoisonError::into_inner) = status;
    }

    fn set_down(&self, error: &ProviderError) {
        let last_error = if error.detail().is_empty() {
            error.to_string()
        } else {
            error.detail().to_owned()
        };
        self.set_status(ProcessStatus::Down { last_error });
    }

    async fn call<P, T>(&self, method: &str, params: &P) -> Result<T, ProviderError>
    where
        P: Serialize + Sync,
        T: DeserializeOwned + Send,
    {
        let mut slot = self.child.lock().await;
        let reusable = match slot.as_mut() {
            Some(running) => running.is_reusable(&self.opts.label),
            None => false,
        };
        if !reusable {
            if let Some(stale) = slot.take() {
                stale.kill().await;
            }
            match self.restart().await {
                Ok(running) => *slot = Some(running),
                Err(e) => {
                    tracing::warn!(
                        target: LOG_TARGET,
                        plugin = %self.opts.label,
                        error = %e,
                        "plugin process could not be started again",
                    );
                    self.set_down(&e);
                    return Err(e);
                }
            }
        }
        let Some(running) = slot.as_mut() else {
            // restart() filled the slot just above; this keeps a bug from panicking.
            return Err(ProviderError::Crashed("no plugin process".to_owned()));
        };
        match running
            .exchange::<P, T>(method, params, self.opts.call_timeout)
            .await
        {
            Ok(answer) => {
                // An error reply still means the process is fine.
                self.set_status(ProcessStatus::Running);
                answer
            }
            Err(failure) => {
                let exit = match slot.take() {
                    Some(running) => running.kill().await,
                    None => None,
                };
                let error = failure.into_error(exit);
                tracing::warn!(
                    target: LOG_TARGET,
                    plugin = %self.opts.label,
                    error = %error,
                    "plugin process stopped",
                );
                self.set_down(&error);
                Err(error)
            }
        }
    }

    /// Starts the file again. Only the version is compared: a new version is
    /// registered only through startup or Update, where its configuration is
    /// checked.
    async fn restart(&self) -> Result<Running, ProviderError> {
        // The directory may have been removed while rpodder ran.
        create_work_dir(&self.opts.work_dir)?;
        let (running, describe) = start_described(&self.path, &self.opts).await?;
        if describe.version != self.describe.version {
            running.kill().await;
            return Err(ProviderError::Crashed(format!(
                "the plugin file changed from {} to {} while rpodder was running; \
                 restart rpodder or use Update",
                self.describe.version, describe.version
            )));
        }
        tracing::info!(target: LOG_TARGET, plugin = %self.opts.label, "plugin process started again");
        Ok(running)
    }
}

#[async_trait::async_trait]
impl Provider for ProcessProvider {
    /// The `Describe` read at spawn.
    fn describe(&self) -> Describe {
        self.describe.clone()
    }

    async fn check(&self, config: &Config) -> Result<(), ProviderError> {
        self.call::<_, IgnoredAny>("check", &ConfigArgs { config })
            .await
            .map(|_| ())
    }

    async fn podcasts(&self, config: &Config) -> Result<Vec<ProviderPodcast>, ProviderError> {
        self.call("podcasts", &ConfigArgs { config }).await
    }

    async fn episodes(
        &self,
        config: &Config,
        podcast: &str,
        since: Option<DateTime<Utc>>,
    ) -> Result<Vec<ProviderEpisode>, ProviderError> {
        self.call(
            "episodes",
            &EpisodesArgs {
                config,
                podcast,
                since,
            },
        )
        .await
    }

    async fn media(&self, config: &Config, request: &MediaRequest) -> Result<Media, ProviderError> {
        // The plugin runs in another cwd.
        let dest = std::path::absolute(&request.dest)
            .map_err(|e| ProviderError::Internal(format!("cannot resolve the destination: {e}")))?;
        self.call(
            "media",
            &MediaArgs {
                config,
                podcast: &request.podcast,
                episode: &request.episode,
                dest: &dest,
                max_bytes: request.max_bytes,
                max_rate: request.max_rate,
            },
        )
        .await
    }

    async fn resolve(&self, config: &Config, url: &str) -> Result<ProviderPodcast, ProviderError> {
        self.call("resolve", &ResolveArgs { config, url }).await
    }
}

/// Cuts `line` to at most `max` bytes, at a char boundary. Used on every
/// stderr line a plugin writes before it is logged.
pub fn truncate_line(line: &str, max: usize) -> &str {
    if line.len() <= max {
        return line;
    }
    let mut end = max;
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    &line[..end]
}

#[derive(Serialize)]
struct Empty {}

#[derive(Serialize)]
struct ConfigArgs<'a> {
    config: &'a Config,
}

#[derive(Serialize)]
struct EpisodesArgs<'a> {
    config: &'a Config,
    podcast: &'a str,
    since: Option<DateTime<Utc>>,
}

/// Serialized in this field order; the limits are left out when None, so a
/// 0.1.0 plugin sees the request it knows.
#[derive(Serialize)]
struct MediaArgs<'a> {
    config: &'a Config,
    podcast: &'a str,
    episode: &'a str,
    dest: &'a Path,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_rate: Option<u64>,
}

#[derive(Serialize)]
struct ResolveArgs<'a> {
    config: &'a Config,
    url: &'a str,
}

#[derive(Serialize)]
struct Request<'a, P> {
    jsonrpc: &'static str,
    id: u64,
    method: &'a str,
    params: &'a P,
}

#[derive(Deserialize)]
#[serde(bound = "T: Deserialize<'de>")]
struct Reply<T> {
    #[serde(default)]
    id: Option<Value>,
    /// Present-but-null must reach `T` (a `check` may answer `null`), so a
    /// missing field and a null one stay apart.
    #[serde(default, deserialize_with = "present")]
    result: Option<T>,
    #[serde(default)]
    error: Option<ReplyError>,
}

#[derive(Deserialize)]
struct ReplyError {
    code: i64,
    #[serde(default)]
    message: String,
    #[serde(default)]
    data: Option<Value>,
}

fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// Why the pipe to a child is no longer usable. Each one ends with the child killed.
enum Failure {
    Timeout,
    Exited,
    Io(std::io::Error),
    /// Text already free of plugin output.
    Reply(String),
}

impl Failure {
    fn into_error(self, exit: Option<ExitStatus>) -> ProviderError {
        match self {
            Self::Timeout => ProviderError::Timeout,
            Self::Exited => ProviderError::Crashed(match exit {
                Some(status) => format!("the plugin exited ({status})"),
                None => "the plugin exited".to_owned(),
            }),
            Self::Io(e) => ProviderError::Crashed(format!("I/O error on the plugin's pipes: {e}")),
            Self::Reply(text) => ProviderError::Crashed(text),
        }
    }
}

/// Never built from `serde_json::Error`'s `Display`, which can quote the
/// input (an unknown variant, for one), and the input may hold tokens.
fn invalid_reply(line: &[u8], error: &serde_json::Error) -> Failure {
    Failure::Reply(format!(
        "invalid reply from the plugin: {} bytes, line {} column {}",
        line.len(),
        error.line(),
        error.column()
    ))
}

fn parse_reply<T: DeserializeOwned>(
    line: &[u8],
    id: u64,
) -> Result<Result<T, ProviderError>, Failure> {
    let reply: Reply<T> = serde_json::from_slice(line).map_err(|e| invalid_reply(line, &e))?;
    if reply.id.as_ref().and_then(Value::as_u64) != Some(id) {
        return Err(Failure::Reply("reply id mismatch".to_owned()));
    }
    if let Some(error) = reply.error {
        let kind = error
            .data
            .as_ref()
            .and_then(|data| data.get("kind"))
            .and_then(Value::as_str);
        return Ok(Err(error_from_reply(error.code, error.message, kind)));
    }
    match reply.result {
        Some(result) => Ok(Ok(result)),
        None => Err(Failure::Reply(
            "invalid reply from the plugin: no result and no error".to_owned(),
        )),
    }
}

/// A live child and its pipes.
struct Running {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    pgid: Option<libc::pid_t>,
    next_id: u64,
    /// Set while a request is unanswered. Still set at the next call means the
    /// previous caller gave up mid-call, so a late reply may be in the pipe.
    in_flight: bool,
}

impl Running {
    async fn start(path: &Path, opts: &SpawnOptions) -> Result<Self, ProviderError> {
        let mut command = Command::new(path);
        command
            .env_clear()
            .envs(child_env(&opts.work_dir, |name| std::env::var_os(name)))
            .current_dir(&opts.work_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Its own group, so a kill reaches the children of a shell plugin too.
            .process_group(0)
            .kill_on_drop(true);
        let mut retries = 0;
        let mut child = loop {
            match command.spawn() {
                Ok(child) => break child,
                Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) && retries < SPAWN_RETRIES => {
                    retries += 1;
                    tokio::time::sleep(SPAWN_RETRY_DELAY).await;
                }
                Err(e) => {
                    return Err(ProviderError::Crashed(format!(
                        "cannot start the plugin: {e}"
                    )));
                }
            }
        };
        // Never 0 or 1: killpg(0) would hit rpodder's own group.
        let pgid = child
            .id()
            .and_then(|pid| libc::pid_t::try_from(pid).ok())
            .filter(|&pid| pid > 1);
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            kill_group(pgid);
            return Err(ProviderError::Crashed(
                "the plugin's pipes are missing".to_owned(),
            ));
        };
        drain_stderr(stderr, opts.label.clone());
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::with_capacity(STDOUT_BUFFER_BYTES, stdout),
            pgid,
            next_id: 1,
            in_flight: false,
        })
    }

    /// True when the child is alive and no request is left unanswered.
    fn is_reusable(&mut self, label: &str) -> bool {
        if self.in_flight {
            tracing::info!(target: LOG_TARGET, plugin = %label, "a call was abandoned; restarting the plugin");
            return false;
        }
        match self.child.try_wait() {
            Ok(None) => true,
            Ok(Some(status)) => {
                tracing::info!(target: LOG_TARGET, plugin = %label, %status, "plugin process exited while idle");
                false
            }
            Err(_) => false,
        }
    }

    /// Ok holds the plugin's answer, which may be an error reply; Err means the
    /// child must be killed.
    async fn exchange<P, T>(
        &mut self,
        method: &str,
        params: &P,
        timeout: Duration,
    ) -> Result<Result<T, ProviderError>, Failure>
    where
        P: Serialize + Sync,
        T: DeserializeOwned,
    {
        let id = self.next_id;
        self.next_id += 1;
        let request = Request {
            jsonrpc: "2.0",
            id,
            method,
            params,
        };
        let Ok(mut bytes) = serde_json::to_vec(&request) else {
            return Ok(Err(ProviderError::Internal(
                "cannot encode the request".to_owned(),
            )));
        };
        bytes.push(b'\n');
        self.in_flight = true;
        let line = match tokio::time::timeout(timeout, self.round_trip(&bytes)).await {
            Err(_) => return Err(Failure::Timeout),
            Ok(result) => result?,
        };
        self.in_flight = false;
        parse_reply(&line, id)
    }

    async fn round_trip(&mut self, request: &[u8]) -> Result<Vec<u8>, Failure> {
        self.stdin.write_all(request).await.map_err(write_failure)?;
        self.stdin.flush().await.map_err(write_failure)?;
        let mut line = Vec::new();
        match read_line(&mut self.stdout, &mut line, MAX_LINE_BYTES, Overflow::Stop).await {
            Ok(LineRead::Line) => Ok(line),
            Ok(LineRead::Eof) => Err(Failure::Exited),
            Ok(LineRead::TooLong) => Err(Failure::Reply(format!(
                "invalid reply from the plugin: longer than {} MiB",
                MAX_LINE_BYTES >> 20
            ))),
            Err(e) => Err(Failure::Io(e)),
        }
    }

    /// Kills the whole group, then reaps the child.
    async fn kill(mut self) -> Option<ExitStatus> {
        // The group first, while the leader is unreaped, so its pid cannot
        // have been reused yet. After `try_wait` has reaped a child that died
        // while idle, this still holds while the group has members, because
        // the kernel never hands out a pid that is still a live group's id; an
        // empty group makes killpg fail with ESRCH, unless the pid counter
        // wrapped and a new process made itself leader of that very group
        // within the few instructions since the reap. The same reasoning
        // covers `Drop`.
        kill_group(self.pgid.take());
        let _ = self.child.start_kill();
        match tokio::time::timeout(REAP_TIMEOUT, self.child.wait()).await {
            Ok(Ok(status)) => Some(status),
            _ => None,
        }
    }
}

/// A `Running` dropped without `kill` (a `ProcessProvider` dropped, or a
/// caller's future dropped mid-call) takes the plugin's own children with it:
/// `kill_on_drop` reaches only the direct child. Runs before the `Child`
/// field drops, so the leader is not reaped yet.
impl Drop for Running {
    fn drop(&mut self) {
        kill_group(self.pgid.take());
    }
}

fn write_failure(error: std::io::Error) -> Failure {
    if error.kind() == std::io::ErrorKind::BrokenPipe {
        Failure::Exited
    } else {
        Failure::Io(error)
    }
}

fn kill_group(pgid: Option<libc::pid_t>) {
    if let Some(pgid) = pgid {
        // SAFETY: killpg only sends a signal and touches no memory. `pgid` is
        // the child's pid, which `process_group(0)` made its own group, and is
        // never 0 or 1.
        unsafe {
            libc::killpg(pgid, libc::SIGKILL);
        }
    }
}

async fn start_described(
    path: &Path,
    opts: &SpawnOptions,
) -> Result<(Running, Describe), ProviderError> {
    let mut running = Running::start(path, opts).await?;
    match running
        .exchange::<Empty, Describe>("describe", &Empty {}, opts.describe_timeout)
        .await
    {
        Ok(Ok(describe)) => Ok((running, describe)),
        Ok(Err(e)) => {
            running.kill().await;
            Err(ProviderError::Crashed(format!("describe failed: {e}")))
        }
        Err(failure) => {
            let exit = running.kill().await;
            Err(failure.into_error(exit))
        }
    }
}

fn create_work_dir(dir: &Path) -> Result<(), ProviderError> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| ProviderError::Crashed(format!("cannot create the work dir: {e}")))
}

/// The whole environment of a plugin: fixed values, the work dir, and the
/// proxy and certificate variables found by `lookup`.
fn child_env(
    work_dir: &Path,
    lookup: impl Fn(&str) -> Option<OsString>,
) -> Vec<(OsString, OsString)> {
    let mut env = vec![
        (OsString::from("PATH"), OsString::from(CHILD_PATH)),
        (OsString::from("LANG"), OsString::from(CHILD_LANG)),
        (OsString::from("HOME"), work_dir.as_os_str().to_owned()),
        (OsString::from("TMPDIR"), work_dir.as_os_str().to_owned()),
    ];
    for name in PASSED_THROUGH {
        if let Some(value) = lookup(name) {
            env.push((OsString::from(name), value));
        }
    }
    env
}

/// Reads stderr until EOF, so a plugin that writes a lot there never blocks
/// on a full pipe.
fn drain_stderr(stderr: ChildStderr, label: String) {
    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr);
        let mut buf = Vec::new();
        // Ends at EOF, or at a read error, when stderr is gone anyway.
        while let Ok(LineRead::Line | LineRead::TooLong) =
            read_line(&mut reader, &mut buf, STDERR_READ_BYTES, Overflow::SkipRest).await
        {
            let text = String::from_utf8_lossy(&buf);
            let line = truncate_line(text.trim_end_matches('\r'), STDERR_LINE_BYTES);
            tracing::info!(target: LOG_TARGET, plugin = %label, "{line}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_env_is_fixed_plus_the_kept_variables() {
        let env = child_env(Path::new("/w"), |name| match name {
            "HTTPS_PROXY" => Some("http://proxy:3128".into()),
            "no_proxy" => Some("localhost".into()),
            "TZ" => Some("Europe/Rome".into()),
            _ => None,
        });
        let pairs: Vec<(String, String)> = env
            .into_iter()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.to_string_lossy().into_owned(),
                )
            })
            .collect();
        let expected: Vec<(String, String)> = [
            ("PATH", "/usr/local/bin:/usr/bin:/bin"),
            ("LANG", "C.UTF-8"),
            ("HOME", "/w"),
            ("TMPDIR", "/w"),
            ("HTTPS_PROXY", "http://proxy:3128"),
            ("no_proxy", "localhost"),
            ("TZ", "Europe/Rome"),
        ]
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
        assert_eq!(pairs, expected);
    }

    #[test]
    fn child_env_asks_only_for_the_kept_variables() {
        let asked = std::cell::RefCell::new(Vec::new());
        child_env(Path::new("/w"), |name| {
            asked.borrow_mut().push(name.to_owned());
            None
        });
        assert_eq!(*asked.borrow(), PASSED_THROUGH.map(str::to_owned).to_vec());
    }

    #[test]
    fn a_reply_that_does_not_parse_is_described_by_position_only() {
        let line = br#"{"jsonrpc":"2.0","id":1,"result":{"kind":"tok-123"}}"#;
        let Err(Failure::Reply(text)) = parse_reply::<Media>(line, 1) else {
            panic!("expected an invalid reply");
        };
        assert!(
            text.starts_with("invalid reply from the plugin: "),
            "{text}"
        );
        assert!(!text.contains("tok-123"), "{text}");
    }

    #[test]
    fn a_reply_with_another_id_is_refused() {
        let line = br#"{"jsonrpc":"2.0","id":2,"result":{}}"#;
        let Err(Failure::Reply(text)) = parse_reply::<IgnoredAny>(line, 1) else {
            panic!("expected a mismatch");
        };
        assert_eq!(text, "reply id mismatch");
    }

    #[test]
    fn check_accepts_any_result_even_null() {
        let line = br#"{"jsonrpc":"2.0","id":1,"result":null}"#;
        assert!(matches!(parse_reply::<IgnoredAny>(line, 1), Ok(Ok(_))));
    }

    #[test]
    fn a_reply_without_result_or_error_is_refused() {
        let line = br#"{"jsonrpc":"2.0","id":1}"#;
        assert!(matches!(
            parse_reply::<IgnoredAny>(line, 1),
            Err(Failure::Reply(_))
        ));
    }

    #[test]
    fn an_error_reply_maps_to_its_variant() {
        let line = br#"{"jsonrpc":"2.0","id":7,"error":{"code":-32000,"message":"nope","data":{"kind":"auth"}}}"#;
        assert!(matches!(
            parse_reply::<IgnoredAny>(line, 7),
            Ok(Err(ProviderError::Auth(m))) if m == "nope"
        ));
    }
}
