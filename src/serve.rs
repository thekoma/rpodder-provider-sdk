use serde::Serialize;
use serde_json::{Map, Value};
use tokio::io::{AsyncBufRead, AsyncWrite, AsyncWriteExt, BufReader};

use crate::Provider;
use crate::protocol::{
    ConfigParams, EpisodesParams, ErrorObject, INVALID_PARAMS, INVALID_REQUEST, LineRead,
    MAX_LINE_BYTES, METHOD_NOT_FOUND, MediaParams, Overflow, PARSE_ERROR, ResolveParams,
    error_object, read_line,
};

const LOG_TARGET: &str = "rpodder_provider_sdk::serve";

#[derive(Serialize)]
struct Reply<'a> {
    jsonrpc: &'static str,
    id: &'a Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<ErrorObject>,
}

enum Outcome {
    Result(Value),
    Error(ErrorObject),
}

fn plain_error(code: i64, message: impl Into<String>) -> Outcome {
    Outcome::Error(ErrorObject {
        code,
        message: message.into(),
        data: None,
    })
}

/// Plugin side: answers requests from `input` on `output` until EOF. The test seam.
///
/// Requests are served one at a time, in order. A line that is not JSON, or is
/// longer than 64 MiB, gets a `-32700` reply and serving goes on; a request
/// without `id` is a notification and gets no reply.
pub async fn serve_io<P, R, W>(provider: P, mut input: R, mut output: W) -> std::io::Result<()>
where
    P: Provider,
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut line = Vec::new();
    loop {
        let reply =
            match read_line(&mut input, &mut line, MAX_LINE_BYTES, Overflow::SkipRest).await? {
                LineRead::Eof => {
                    output.flush().await?;
                    return Ok(());
                }
                LineRead::TooLong => {
                    tracing::warn!(
                        target: LOG_TARGET,
                        "request line longer than {} MiB discarded",
                        MAX_LINE_BYTES >> 20
                    );
                    Some(encode(&Value::Null, parse_error()))
                }
                LineRead::Line => handle_line(&provider, &line).await,
            };
        if let Some(mut bytes) = reply {
            bytes.push(b'\n');
            output.write_all(&bytes).await?;
            output.flush().await?;
        }
    }
}

/// Builds a current-thread runtime and serves stdin/stdout. Exits 0 on EOF,
/// 1 on an I/O error.
pub fn run<P: Provider>(provider: P) -> ! {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("cannot start the async runtime: {e}");
            std::process::exit(1);
        }
    };
    let served = runtime.block_on(serve_io(
        provider,
        BufReader::new(tokio::io::stdin()),
        tokio::io::stdout(),
    ));
    match served {
        Ok(()) => std::process::exit(0),
        Err(e) => {
            eprintln!("stdio error: {e}");
            std::process::exit(1);
        }
    }
}

fn parse_error() -> Outcome {
    plain_error(PARSE_ERROR, "parse error")
}

/// The diagnostics give sizes and positions only: a request carries the
/// plugin's credentials, and a plugin that installs a tracing subscriber
/// writes these lines to rpodder's log.
async fn handle_line<P: Provider>(provider: &P, line: &[u8]) -> Option<Vec<u8>> {
    let message = match serde_json::from_slice::<Value>(line) {
        Ok(message) => message,
        Err(e) => {
            tracing::warn!(
                target: LOG_TARGET,
                "request line is not JSON: {} bytes, line {} column {}",
                line.len(),
                e.line(),
                e.column()
            );
            return Some(encode(&Value::Null, parse_error()));
        }
    };
    let Value::Object(mut request) = message else {
        tracing::warn!(target: LOG_TARGET, "request line is not a JSON object");
        return Some(encode(
            &Value::Null,
            plain_error(INVALID_REQUEST, "invalid request"),
        ));
    };
    // A notification asks for no reply, and nothing here is worth doing
    // without one, so it is not run at all.
    let id = request.remove("id")?;
    let Some(Value::String(method)) = request.remove("method") else {
        tracing::warn!(target: LOG_TARGET, "request without a method name");
        return Some(encode(&id, plain_error(INVALID_REQUEST, "invalid request")));
    };
    let params = request
        .remove("params")
        .unwrap_or_else(|| Value::Object(Map::new()));
    let outcome = dispatch(provider, &method, params).await;
    Some(encode(&id, outcome))
}

async fn dispatch<P: Provider>(provider: &P, method: &str, params: Value) -> Outcome {
    match method {
        "describe" => to_result(Ok(provider.describe())),
        "check" => match parse::<ConfigParams>(params) {
            Ok(p) => to_result(provider.check(&p.config).await.map(|()| Map::new())),
            Err(e) => e,
        },
        "podcasts" => match parse::<ConfigParams>(params) {
            Ok(p) => to_result(provider.podcasts(&p.config).await),
            Err(e) => e,
        },
        "episodes" => match parse::<EpisodesParams>(params) {
            Ok(p) => to_result(provider.episodes(&p.config, &p.podcast, p.since).await),
            Err(e) => e,
        },
        "media" => match parse::<MediaParams>(params) {
            Ok(p) => {
                let request = crate::MediaRequest {
                    podcast: p.podcast,
                    episode: p.episode,
                    dest: p.dest,
                    max_bytes: p.max_bytes,
                    max_rate: p.max_rate,
                };
                to_result(provider.media(&p.config, &request).await)
            }
            Err(e) => e,
        },
        "resolve" => match parse::<ResolveParams>(params) {
            Ok(p) => to_result(provider.resolve(&p.config, &p.url).await),
            Err(e) => e,
        },
        _ => plain_error(METHOD_NOT_FOUND, "method not found"),
    }
}

/// A fixed message: serde's text can quote the value it refused, which may be
/// a credential from the config, and an error from a `Value` has no position
/// to give instead.
fn parse<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, Outcome> {
    serde_json::from_value(params).map_err(|_| plain_error(INVALID_PARAMS, "invalid params"))
}

fn to_result<T: Serialize>(result: Result<T, crate::ProviderError>) -> Outcome {
    match result {
        Ok(value) => match serde_json::to_value(value) {
            Ok(value) => Outcome::Result(value),
            Err(_) => Outcome::Error(error_object(&crate::ProviderError::Internal(
                "cannot encode the result".to_owned(),
            ))),
        },
        Err(e) => Outcome::Error(error_object(&e)),
    }
}

fn encode(id: &Value, outcome: Outcome) -> Vec<u8> {
    let (result, error) = match outcome {
        Outcome::Result(value) => (Some(value), None),
        Outcome::Error(error) => (None, Some(error)),
    };
    let reply = Reply {
        jsonrpc: "2.0",
        id,
        result,
        error,
    };
    // Every part is already a JSON value or a plain struct of strings, so this
    // cannot fail; the fallback keeps the pipe in step if it ever does.
    serde_json::to_vec(&reply).unwrap_or_else(|_| {
        br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"internal error"}}"#
            .to_vec()
    })
}
