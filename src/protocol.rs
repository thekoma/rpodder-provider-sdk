//! Newline-delimited JSON-RPC 2.0 over stdio: the pieces both sides share.

use std::io;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt};

use crate::ProviderError;

/// One protocol line, without its newline, is at most this long.
pub(crate) const MAX_LINE_BYTES: usize = 64 * 1024 * 1024;

pub(crate) const PARSE_ERROR: i64 = -32700;
pub(crate) const INVALID_REQUEST: i64 = -32600;
pub(crate) const METHOD_NOT_FOUND: i64 = -32601;
pub(crate) const INVALID_PARAMS: i64 = -32602;
pub(crate) const PROVIDER_ERROR: i64 = -32000;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LineRead {
    Eof,
    Line,
    TooLong,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Overflow {
    /// Return as soon as the limit is passed. The host uses it on the plugin's
    /// stdout: it kills the child anyway, and must not wait for a newline that
    /// may never come.
    #[cfg_attr(not(feature = "host"), allow(dead_code))]
    Stop,
    /// Consume the rest of the line, so the next read starts on a fresh line.
    SkipRest,
}

/// Reads one line into `buf` (cleared first, newline not included), keeping at
/// most `max` bytes. A line that ends at EOF without a newline still counts.
pub(crate) async fn read_line<R>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max: usize,
    overflow: Overflow,
) -> io::Result<LineRead>
where
    R: AsyncBufRead + Unpin,
{
    buf.clear();
    let mut too_long = false;
    let mut read_any = false;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(match (too_long, read_any) {
                (true, _) => LineRead::TooLong,
                (false, true) => LineRead::Line,
                (false, false) => LineRead::Eof,
            });
        }
        read_any = true;
        let (chunk, consumed, ended) = match available.iter().position(|&b| b == b'\n') {
            Some(i) => (&available[..i], i + 1, true),
            None => (available, available.len(), false),
        };
        if !too_long {
            let room = max.saturating_sub(buf.len());
            if chunk.len() > room {
                buf.extend_from_slice(&chunk[..room]);
                too_long = true;
            } else {
                buf.extend_from_slice(chunk);
            }
        }
        reader.consume(consumed);
        if ended {
            return Ok(if too_long {
                LineRead::TooLong
            } else {
                LineRead::Line
            });
        }
        if too_long && matches!(overflow, Overflow::Stop) {
            return Ok(LineRead::TooLong);
        }
    }
}

#[derive(Serialize)]
pub(crate) struct ErrorObject {
    pub code: i64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// What a plugin sends for a failed call. Host-only kinds go out as
/// `internal`, so the host never mistakes a plugin's error for its own.
pub(crate) fn error_object(error: &ProviderError) -> ErrorObject {
    let kind = match error {
        ProviderError::Timeout | ProviderError::Crashed(_) | ProviderError::Incompatible(_) => {
            "internal"
        }
        other => other.kind(),
    };
    ErrorObject {
        code: PROVIDER_ERROR,
        message: error.detail().to_owned(),
        data: Some(serde_json::json!({ "kind": kind })),
    }
}

/// The host's reading of an error reply. `-32601` is Unsupported; anything
/// that is not a plugin-side kind under `-32000` is Internal.
#[cfg(feature = "host")]
pub(crate) fn error_from_reply(code: i64, message: String, kind: Option<&str>) -> ProviderError {
    if code == METHOD_NOT_FOUND {
        return ProviderError::Unsupported;
    }
    if code != PROVIDER_ERROR {
        return ProviderError::Internal(message);
    }
    match kind {
        Some("unsupported") => ProviderError::Unsupported,
        Some("auth") => ProviderError::Auth(message),
        Some("limited") => ProviderError::Limited(message),
        Some("blocked") => ProviderError::Blocked(message),
        Some("bad_request") => ProviderError::BadRequest(message),
        _ => ProviderError::Internal(message),
    }
}

/// `params` of `check` and `podcasts`.
#[derive(Deserialize)]
pub(crate) struct ConfigParams {
    pub config: crate::Config,
}

#[derive(Deserialize)]
pub(crate) struct EpisodesParams {
    pub config: crate::Config,
    pub podcast: String,
    #[serde(default)]
    pub since: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Deserialize)]
pub(crate) struct MediaParams {
    pub config: crate::Config,
    pub podcast: String,
    pub episode: String,
    pub dest: std::path::PathBuf,
    /// Absent from a 0.1.0 host.
    #[serde(default)]
    pub max_bytes: Option<u64>,
    #[serde(default)]
    pub max_rate: Option<u64>,
}

#[derive(Deserialize)]
pub(crate) struct ResolveParams {
    pub config: crate::Config,
    pub url: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn read_all(input: &[u8], max: usize, overflow: Overflow) -> Vec<(LineRead, Vec<u8>)> {
        let mut reader = tokio::io::BufReader::with_capacity(4, input);
        let mut buf = Vec::new();
        let mut out = Vec::new();
        loop {
            let read = read_line(&mut reader, &mut buf, max, overflow)
                .await
                .expect("in-memory read");
            if read == LineRead::Eof {
                return out;
            }
            out.push((read, buf.clone()));
        }
    }

    #[tokio::test]
    async fn reads_lines_and_a_last_line_without_newline() {
        let lines = read_all(b"ab\n\ncd", 8, Overflow::SkipRest).await;
        assert_eq!(
            lines,
            vec![
                (LineRead::Line, b"ab".to_vec()),
                (LineRead::Line, Vec::new()),
                (LineRead::Line, b"cd".to_vec()),
            ]
        );
    }

    #[tokio::test]
    async fn skip_rest_drops_a_long_line_and_goes_on() {
        let lines = read_all(b"0123456789\nok\n", 5, Overflow::SkipRest).await;
        assert_eq!(
            lines,
            vec![
                (LineRead::TooLong, b"01234".to_vec()),
                (LineRead::Line, b"ok".to_vec()),
            ]
        );
    }

    #[tokio::test]
    async fn a_line_of_exactly_max_bytes_fits() {
        let lines = read_all(b"01234\n", 5, Overflow::SkipRest).await;
        assert_eq!(lines, vec![(LineRead::Line, b"01234".to_vec())]);
    }

    #[tokio::test]
    async fn stop_returns_before_the_newline() {
        let mut reader = tokio::io::BufReader::with_capacity(4, &b"0123456789abcdef\nok\n"[..]);
        let mut buf = Vec::new();
        let read = read_line(&mut reader, &mut buf, 5, Overflow::Stop)
            .await
            .expect("in-memory read");
        assert_eq!(read, LineRead::TooLong);
        let mut rest = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut reader, &mut rest)
            .await
            .expect("in-memory read");
        assert!(rest.ends_with(b"\nok\n") && rest.len() > 4, "stopped early");
    }

    #[test]
    fn host_only_errors_go_out_as_internal() {
        let obj = error_object(&ProviderError::Crashed("x".into()));
        assert_eq!(obj.code, PROVIDER_ERROR);
        assert_eq!(obj.message, "x");
        assert_eq!(obj.data, Some(serde_json::json!({"kind": "internal"})));
        let obj = error_object(&ProviderError::Timeout);
        assert_eq!(obj.message, "");
        assert_eq!(obj.data, Some(serde_json::json!({"kind": "internal"})));
    }

    #[cfg(feature = "host")]
    #[test]
    fn error_replies_map_back_to_variants() {
        let m = |code, kind| error_from_reply(code, "m".into(), kind);
        assert!(matches!(m(-32601, None), ProviderError::Unsupported));
        assert!(matches!(
            m(-32000, Some("unsupported")),
            ProviderError::Unsupported
        ));
        assert!(matches!(m(-32000, Some("auth")), ProviderError::Auth(s) if s == "m"));
        assert!(matches!(
            m(-32000, Some("limited")),
            ProviderError::Limited(_)
        ));
        assert!(matches!(
            m(-32000, Some("blocked")),
            ProviderError::Blocked(_)
        ));
        assert!(matches!(
            m(-32000, Some("bad_request")),
            ProviderError::BadRequest(_)
        ));
        assert!(matches!(
            m(-32000, Some("internal")),
            ProviderError::Internal(_)
        ));
        assert!(matches!(
            m(-32000, Some("crashed")),
            ProviderError::Internal(_)
        ));
        assert!(matches!(
            m(-32000, Some("timeout")),
            ProviderError::Internal(_)
        ));
        assert!(matches!(
            m(-32000, Some("nope")),
            ProviderError::Internal(_)
        ));
        assert!(matches!(m(-32000, None), ProviderError::Internal(_)));
        assert!(matches!(
            m(-32602, Some("auth")),
            ProviderError::Internal(_)
        ));
    }
}
