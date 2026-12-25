//! How a filesystem path becomes JSON, and back.
//!
//! These encoders sit behind `#[serde(with = ...)]` on the packet, so a path
//! that is not UTF-8 survives into the JSON instead of being lost.
//!
//! A valid-UTF-8 path is a plain JSON string. On Unix a path that is not valid
//! UTF-8 still has to round-trip exactly, so it serializes as
//! `{"bytes_hex": "..."}` — lossy decoding would silently rename a file inside
//! an artifact that claims to describe it.
//!
//! `display` escapes control characters and invalid bytes, so a filename cannot
//! forge a heading or an ANSI escape in human output.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::ser::SerializeSeq as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Deserialize)]
#[serde(untagged)]
enum EncodedPath {
    Text(String),
    Bytes { bytes_hex: String },
}

struct PathRef<'a>(&'a Path);

impl Serialize for PathRef<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        if let Some(text) = self.0.to_str() {
            serializer.serialize_str(text)
        } else {
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt as _;
                #[derive(Serialize)]
                struct Bytes {
                    bytes_hex: String,
                }
                Bytes {
                    bytes_hex: hex(self.0.as_os_str().as_bytes()),
                }
                .serialize(serializer)
            }
            #[cfg(not(unix))]
            {
                Err(serde::ser::Error::custom("path is not valid UTF-8"))
            }
        }
    }
}

fn decode<E: serde::de::Error>(encoded: EncodedPath) -> Result<PathBuf, E> {
    match encoded {
        EncodedPath::Text(text) => Ok(PathBuf::from(text)),
        EncodedPath::Bytes { bytes_hex } => {
            let bytes = unhex(&bytes_hex).map_err(E::custom)?;
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStringExt as _;
                Ok(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
            }
            #[cfg(not(unix))]
            {
                let _ = bytes;
                Err(E::custom("raw path bytes are only supported on Unix"))
            }
        }
    }
}

pub mod one {
    use super::*;

    pub fn serialize<S>(path: &Path, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        PathRef(path).serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<PathBuf, D::Error>
    where
        D: Deserializer<'de>,
    {
        decode(EncodedPath::deserialize(deserializer)?)
    }
}

pub mod option {
    use super::*;

    pub fn serialize<S>(path: &Option<PathBuf>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        path.as_deref().map(PathRef).serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<PathBuf>, D::Error>
    where
        D: Deserializer<'de>,
    {
        Option::<EncodedPath>::deserialize(deserializer)?
            .map(decode)
            .transpose()
    }
}

pub mod vec {
    use super::*;

    pub fn serialize<S>(paths: &[PathBuf], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut sequence = serializer.serialize_seq(Some(paths.len()))?;
        for path in paths {
            sequence.serialize_element(&PathRef(path))?;
        }
        sequence.end()
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<PathBuf>, D::Error>
    where
        D: Deserializer<'de>,
    {
        Vec::<EncodedPath>::deserialize(deserializer)?
            .into_iter()
            .map(decode)
            .collect()
    }
}

pub mod option_vec {
    use super::*;

    pub fn serialize<S>(paths: &Option<Vec<PathBuf>>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match paths {
            Some(paths) => super::vec::serialize(paths, serializer),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<Vec<PathBuf>>, D::Error>
    where
        D: Deserializer<'de>,
    {
        Option::<Vec<EncodedPath>>::deserialize(deserializer)?
            .map(|paths| paths.into_iter().map(decode).collect())
            .transpose()
    }
}

/// A path's bytes, as git and sykli compare them: exactly on Unix.
pub fn bytes(path: &Path) -> std::borrow::Cow<'_, [u8]> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        std::borrow::Cow::Borrowed(path.as_os_str().as_bytes())
    }
    #[cfg(not(unix))]
    {
        std::borrow::Cow::Owned(path.to_string_lossy().into_owned().into_bytes())
    }
}

pub fn from_git_bytes(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt as _;
        PathBuf::from(std::ffi::OsString::from_vec(bytes.to_vec()))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
    }
}

pub fn display(path: &Path) -> String {
    if let Some(text) = path.to_str() {
        return escape_text(text);
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        path.as_os_str()
            .as_bytes()
            .iter()
            .fold(String::new(), |mut output, byte| {
                if byte.is_ascii_graphic() && *byte != b'\\' {
                    output.push(*byte as char);
                } else if *byte == b' ' {
                    output.push(' ');
                } else {
                    let _ = write!(output, "\\x{byte:02x}");
                }
                output
            })
    }
    #[cfg(not(unix))]
    {
        path.to_string_lossy().into_owned()
    }
}

/// Whether a character must be written as a visible escape in human-facing
/// output: a control character (Unicode Cc), or a format character whose only
/// effect on a terminal is to reorder, overlay or conceal display without a
/// visible glyph of its own.
///
/// The set is deliberate and mirrors the test oracle in `tests/common/mod.rs`:
///
/// - the Unicode bidi controls (Bidi_Control: U+061C, U+200E–U+200F,
///   U+202A–U+202E, U+2066–U+2069) — they reorder or overlay displayed text,
///   the trojan-source vector;
/// - the invisible spacers U+00AD (SOFT HYPHEN), U+200B (ZERO WIDTH SPACE)
///   and U+FEFF (ZERO WIDTH NO-BREAK SPACE) — they conceal characters;
/// - the line and paragraph separators U+2028 and U+2029 — in line-oriented
///   consumers (editors, logs, JSON-adjacent tooling) they break a line, so
///   raw they forge one; session and occurrence validation already refuses
///   them for the same reason.
///
/// Two format characters deliberately pass through, documented as the
/// exception: U+200C (ZWNJ) and U+200D (ZWJ) carry a legitimate rendered role
/// in Indic/Persian orthography and emoji ligatures, so escaping them would
/// visibly break legitimate Unicode. They are invisible in a terminal and
/// could conceal a character; that residual is recorded for owner review.
fn concealed_or_display_altering(character: char) -> bool {
    character.is_control()
        || matches!(character,
            '\u{00AD}'
            | '\u{061C}'
            | '\u{200B}'
            | '\u{200E}' | '\u{200F}'
            | '\u{2028}' | '\u{2029}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
        )
}

/// Text a person or an agent declared, made safe for human output: each
/// control or display-altering character (see
/// [`concealed_or_display_altering`]) is written as a visible escape (`\n`,
/// `\r`, `\t`, `\u{1b}`, `\u{202e}`, …) and a backslash is doubled, so
/// declared text can neither forge a line, carry a terminal escape, nor
/// reorder or conceal what a reader sees. Nothing is silently stripped or
/// dropped — multiline text stays visible as escaped newlines — and the
/// notation is non-lossy, never the replacement character U+FFFD.
/// Legitimate text — Unicode, punctuation, spaces, quotes — passes through
/// unchanged. This is the same notation [`display`] uses for a path's text.
pub fn escape_text(text: &str) -> String {
    text.chars().fold(String::new(), |mut output, character| {
        match character {
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            '\\' => output.push_str("\\\\"),
            value if concealed_or_display_altering(value) => {
                let _ = write!(output, "\\u{{{:x}}}", value as u32);
            }
            value => output.push(value),
        }
        output
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut output, byte| {
        let _ = write!(output, "{byte:02x}");
        output
    })
}

fn unhex(text: &str) -> Result<Vec<u8>, &'static str> {
    if !text.len().is_multiple_of(2) {
        return Err("path bytes_hex must contain an even number of digits");
    }
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let digits = std::str::from_utf8(pair).map_err(|_| "path bytes_hex is not ASCII")?;
            u8::from_str_radix(digits, 16).map_err(|_| "path bytes_hex contains a non-hex digit")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_text_keeps_legitimate_text_verbatim() {
        // Unicode, punctuation, spaces, quotes and percents are not controls.
        let legitimate = "café → ship it: 100% \"done\"";
        assert_eq!(escape_text(legitimate), legitimate);
        assert_eq!(
            escape_text("src/a b.rs, docs/über.md"),
            "src/a b.rs, docs/über.md"
        );
        assert_eq!(escape_text(""), "");
    }

    #[test]
    fn escape_text_makes_controls_visible_without_dropping_text() {
        // Multiline text stays whole, its newlines visible as `\n`.
        assert_eq!(
            escape_text("first line\nsecond line"),
            "first line\\nsecond line"
        );
        assert_eq!(escape_text("a\r\nb\tc"), "a\\r\\nb\\tc");
        // A terminal escape becomes a visible, non-lossy indicator.
        assert_eq!(escape_text("x\u{1b}[31my"), "x\\u{1b}[31my");
        assert_eq!(escape_text("\u{7f}"), "\\u{7f}");
        // A backslash is doubled so an escape cannot be forged by one.
        assert_eq!(escape_text("a\\nb"), "a\\\\nb");
        // No control character survives, and no text is lost.
        let hostile = "legit\nFORGED\u{1b}[31m";
        let escaped = escape_text(hostile);
        assert!(!escaped.chars().any(|c| c.is_control()), "{escaped:?}");
        assert!(escaped.contains("FORGED"), "{escaped:?}");
    }

    /// WP-04 review finding: `char::is_control` covers only Cc, so bidi
    /// controls and invisible format characters used to pass through raw and
    /// could reorder or conceal what a reader sees. They are escaped visibly
    /// and non-lossily now.
    #[test]
    fn escape_text_makes_bidi_and_invisible_format_characters_visible() {
        // The canonical bidi ranges (Bidi_Control).
        for c in [
            '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}',
            '\u{202E}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
        ] {
            let escaped = escape_text(&format!("safe{c}FORGED{c}END"));
            assert!(
                !escaped.contains(c),
                "U+{:04X} passed through raw: {escaped:?}",
                c as u32
            );
            assert!(
                escaped.contains("FORGED"),
                "text lost for U+{:04X}",
                c as u32
            );
            assert!(
                escaped.contains(&format!("\\u{{{:x}}}", c as u32)),
                "U+{:04X} not visibly escaped: {escaped:?}",
                c as u32
            );
        }
        // The invisible spacers assessed in review.
        for c in ['\u{00AD}', '\u{200B}', '\u{FEFF}'] {
            let escaped = escape_text(&format!("a{c}b"));
            assert!(!escaped.contains(c), "U+{:04X} raw: {escaped:?}", c as u32);
            assert_eq!(escaped, format!("a\\u{{{:x}}}b", c as u32));
        }
        // The line and paragraph separators: raw, they forge a line in
        // line-oriented consumers (second review finding; session and
        // occurrence validation already refuses them for the same reason).
        for c in ['\u{2028}', '\u{2029}'] {
            let escaped = escape_text(&format!("a{c}b"));
            assert!(!escaped.contains(c), "U+{:04X} raw: {escaped:?}", c as u32);
            assert_eq!(escaped, format!("a\\u{{{:x}}}b", c as u32));
        }
        // The documented exception: ZWNJ and ZWJ keep their legitimate
        // rendered role (Indic/Persian orthography, emoji ligatures).
        assert_eq!(escape_text("a\u{200C}b"), "a\u{200C}b");
        assert_eq!(
            escape_text("👨\u{200D}👩\u{200D}👧"),
            "👨\u{200D}👩\u{200D}👧"
        );
        // Legitimate Unicode without format characters is untouched.
        assert_eq!(
            escape_text("café → Шифр · 中文 · 🚀"),
            "café → Шифр · 中文 · 🚀"
        );
    }

    #[cfg(unix)]
    #[test]
    fn invalid_utf8_round_trips_through_the_encoded_form() {
        use std::os::unix::ffi::OsStringExt as _;
        let path = PathBuf::from(std::ffi::OsString::from_vec(vec![b'a', 0xff, b'\n']));
        let json = serde_json::to_string(&PathRef(&path)).unwrap();
        assert_eq!(json, r#"{"bytes_hex":"61ff0a"}"#);
        let decoded = decode::<serde_json::Error>(serde_json::from_str(&json).unwrap()).unwrap();
        assert_eq!(decoded, path);
        assert_eq!(display(&path), r"a\xff\x0a");
    }
}
