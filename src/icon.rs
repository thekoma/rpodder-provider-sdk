//! A plugin's icon: a small PNG or WebP carried in `describe` as a data URI.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

/// The largest icon, decoded.
pub const ICON_MAX_BYTES: usize = 16 * 1024;

const PNG_PREFIX: &str = "data:image/png;base64,";
const WEBP_PREFIX: &str = "data:image/webp;base64,";
const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
/// The longest base64 payload of an icon within the limit: 4·⌈16384/3⌉.
const MAX_PAYLOAD_CHARS: usize = 4 * ICON_MAX_BYTES.div_ceil(3);

const TOO_LARGE: &str = "icon is larger than 16 KiB";

/// A parsed icon: its media type and its bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Icon {
    /// `image/png` or `image/webp`.
    pub content_type: &'static str,
    pub bytes: Vec<u8>,
}

/// Checks a `describe.icon` and decodes it. The error never quotes the data.
///
/// Accepted: exactly `data:image/png;base64,` or `data:image/webp;base64,`,
/// then standard padded base64 with no whitespace, decoding to 1 to
/// [`ICON_MAX_BYTES`] bytes whose signature matches the type. Dimensions are
/// not checked: hosts draw the icon in a square box.
pub fn parse_icon(data_uri: &str) -> Result<Icon, String> {
    let (content_type, payload) = if let Some(rest) = data_uri.strip_prefix(PNG_PREFIX) {
        ("image/png", rest)
    } else if let Some(rest) = data_uri.strip_prefix(WEBP_PREFIX) {
        ("image/webp", rest)
    } else {
        return Err("icon must be a data:image/png or data:image/webp base64 URI".to_owned());
    };
    if payload.len() > MAX_PAYLOAD_CHARS {
        return Err(TOO_LARGE.to_owned());
    }
    let bytes = STANDARD
        .decode(payload)
        .map_err(|_| "icon is not valid base64".to_owned())?;
    if bytes.is_empty() {
        return Err("icon is empty".to_owned());
    }
    if bytes.len() > ICON_MAX_BYTES {
        return Err(TOO_LARGE.to_owned());
    }
    let signature_ok = match content_type {
        "image/png" => bytes.starts_with(&PNG_SIGNATURE),
        _ => bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
    };
    if !signature_ok {
        return Err(match content_type {
            "image/png" => "icon bytes are not a PNG",
            _ => "icon bytes are not a WebP",
        }
        .to_owned());
    }
    Ok(Icon {
        content_type,
        bytes,
    })
}

/// The data URI of an icon, for `describe.icon`: `content_type` is
/// `image/png` or `image/webp`. Check the result with [`parse_icon`] in a test.
pub fn icon_data_uri(content_type: &str, bytes: &[u8]) -> String {
    format!("data:{content_type};base64,{}", STANDARD.encode(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1×1 PNG.
    const PNG_1X1: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
    const MARKER: &str = "SECRETMARKER";

    fn webp() -> Vec<u8> {
        // RIFF, the size of what follows, WEBP, then a VP8L chunk header.
        let mut b = b"RIFF".to_vec();
        b.extend_from_slice(&12u32.to_le_bytes());
        b.extend_from_slice(b"WEBPVP8L");
        b.extend_from_slice(&0u32.to_le_bytes());
        b
    }

    fn assert_refused(uri: &str, expected: &str) {
        let err = parse_icon(uri).expect_err("refused");
        assert_eq!(err, expected);
        assert!(!err.contains(MARKER));
    }

    #[test]
    fn accepts_a_png() {
        let icon = parse_icon(&format!("{PNG_PREFIX}{PNG_1X1}")).unwrap();
        assert_eq!(icon.content_type, "image/png");
        assert!(icon.bytes.starts_with(&PNG_SIGNATURE));
    }

    #[test]
    fn accepts_a_webp() {
        let uri = format!("{WEBP_PREFIX}{}", STANDARD.encode(webp()));
        let icon = parse_icon(&uri).unwrap();
        assert_eq!(icon.content_type, "image/webp");
        assert_eq!(icon.bytes, webp());
    }

    #[test]
    fn refuses_other_types_and_case() {
        let wrong_type = "icon must be a data:image/png or data:image/webp base64 URI";
        assert_refused(&format!("data:image/svg+xml;base64,{MARKER}"), wrong_type);
        assert_refused(&format!("data:image/jpeg;base64,{MARKER}"), wrong_type);
        assert_refused(&format!("data:IMAGE/PNG;base64,{PNG_1X1}"), wrong_type);
        assert_refused(MARKER, wrong_type);
    }

    #[test]
    fn refuses_bad_base64() {
        assert_refused(
            &format!("{PNG_PREFIX}!!!{MARKER}"),
            "icon is not valid base64",
        );
        assert_refused(
            &format!("{PNG_PREFIX}{PNG_1X1}\n"),
            "icon is not valid base64",
        );
        assert_refused(PNG_PREFIX, "icon is empty");
    }

    #[test]
    fn refuses_large_icons() {
        let mut big = PNG_SIGNATURE.to_vec();
        big.resize(ICON_MAX_BYTES + 1, 0);
        assert_refused(&format!("{PNG_PREFIX}{}", STANDARD.encode(&big)), TOO_LARGE);
        // Refused by length, before decoding.
        let long = "A".repeat(MAX_PAYLOAD_CHARS + 4);
        assert_refused(&format!("{PNG_PREFIX}{long}"), TOO_LARGE);
        // The limit itself passes.
        big.truncate(ICON_MAX_BYTES);
        assert!(parse_icon(&format!("{PNG_PREFIX}{}", STANDARD.encode(&big))).is_ok());
    }

    #[test]
    fn refuses_a_mislabelled_icon() {
        let png = STANDARD.decode(PNG_1X1).unwrap();
        assert_refused(
            &format!("{WEBP_PREFIX}{}", STANDARD.encode(&png)),
            "icon bytes are not a WebP",
        );
        assert_refused(
            &format!("{PNG_PREFIX}{}", STANDARD.encode(webp())),
            "icon bytes are not a PNG",
        );
        let mut marked = MARKER.as_bytes().to_vec();
        marked.resize(16, 0);
        assert_refused(
            &format!("{PNG_PREFIX}{}", STANDARD.encode(&marked)),
            "icon bytes are not a PNG",
        );
    }

    #[test]
    fn data_uri_round_trips() {
        let png = STANDARD.decode(PNG_1X1).unwrap();
        let uri = icon_data_uri("image/png", &png);
        assert_eq!(uri, format!("{PNG_PREFIX}{PNG_1X1}"));
        assert_eq!(parse_icon(&uri).unwrap().bytes, png);
        let webp = webp();
        assert_eq!(
            parse_icon(&icon_data_uri("image/webp", &webp))
                .unwrap()
                .bytes,
            webp
        );
    }
}
