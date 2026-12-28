//! Format only the display copy. The original stays intact for insertion.
use metldr_conversation::MAX_QUESTION_BYTES;

const MAX_DEPTH: usize = 32;
const MAX_DISPLAY: usize = 4 * MAX_QUESTION_BYTES;

/// Validate without building a map or converting numeric literals.
pub(super) fn pretty(source: &str) -> Option<String> {
    if source.len() > MAX_QUESTION_BYTES { return None; }
    serde_json::from_str::<serde::de::IgnoredAny>(source).ok()?;

    let mut line = [b' '; 1 + 2 * MAX_DEPTH];
    line[0] = b'\n';
    let mut depth = 0usize;
    let mut previous = b' ';
    let mut out = Vec::with_capacity(source.len());
    let mut rest = source.trim_ascii_start();
    while let Some(&ch) = rest.as_bytes().first() {
        if matches!(ch, b'}' | b']') { depth = depth.checked_sub(1)?; }
        let gap: &[u8] = match (previous, ch) {
            (b'{', b'}') | (b'[', b']') => b"",
            (b'{' | b'[' | b',', _) | (_, b'}' | b']') => &line[..=2 * depth],
            (b':', _) => b" ",
            _ => b"",
        };
        if matches!(ch, b'{' | b'[') {
            if depth == MAX_DEPTH { return None; }
            depth += 1;
        }
        // Only strings can contain non-ASCII bytes or structural punctuation.
        let len = if ch == b'"' { string_len(rest)? } else { 1 };
        if out.len() + gap.len() + len > MAX_DISPLAY { return None; }
        out.extend_from_slice(gap);
        out.extend_from_slice(&rest.as_bytes()[..len]);
        rest = rest[len..].trim_ascii_start();
        previous = ch;
    }
    if out == source.as_bytes() { return None; }
    String::from_utf8(out).ok()
}

fn string_len(input: &str) -> Option<usize> {
    let first = 1 + input[1..].find(['"', '\\'])?;
    if input.as_bytes()[first] == b'"' { return Some(first + 1); }
    // IgnoredAny accepts lone surrogate escapes. Validate escaped strings as
    // Unicode, then copy their exact source spelling using the consumed length.
    let mut token = serde_json::Deserializer::from_str(input).into_iter::<String>();
    token.next()?.ok()?;
    Some(token.byte_offset())
}
