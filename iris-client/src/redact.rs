#[cfg(test)]
mod tests;

use std::borrow::Cow;

const LINE_PREFIXES: [&str; 7] = [
    "authorization:",
    "x-iris-secret:",
    "x-iris-token:",
    "x-iris-signature:",
    "x-api-key:",
    "cookie:",
    "set-cookie:",
];

pub fn redact_cow(text: &str) -> Cow<'_, str> {
    let bytes = text.as_bytes();
    let mut output: Option<String> = None;
    let mut copied = 0;
    let mut pos = 0;
    while pos < bytes.len() {
        if !starts_candidate(bytes[pos]) {
            pos += 1;
            continue;
        }
        let Some((start, end, next)) = match_redaction(text, pos) else {
            pos += 1;
            continue;
        };
        if &text[start..end] != "***" {
            let buffer = output.get_or_insert_with(|| String::with_capacity(text.len()));
            buffer.push_str(&text[copied..start]);
            buffer.push_str("***");
            copied = end;
        }
        pos = next;
    }
    match output {
        Some(mut buffer) => {
            buffer.push_str(&text[copied..]);
            Cow::Owned(buffer)
        }
        None => Cow::Borrowed(text),
    }
}

pub fn redact(text: &str) -> String {
    redact_cow(text).into_owned()
}

pub fn redacted_url(raw: &str) -> String {
    let target = raw.trim();
    if target.is_empty() {
        return String::new();
    }
    let without_fragment = target.split_once('#').map_or(target, |(head, _)| head);
    let without_query = without_fragment
        .split_once('?')
        .map_or(without_fragment, |(head, _)| head);
    let stripped = strip_userinfo(without_query);
    if stripped.trim().is_empty() {
        if target.contains(['?', '#', '@']) {
            return "request".to_owned();
        }
        return target.to_owned();
    }
    stripped
}

fn strip_userinfo(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let (authority, path) = rest.split_at(authority_end);
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    format!("{scheme}://{host}{path}")
}

const fn starts_candidate(byte: u8) -> bool {
    matches!(
        byte,
        b'a' | b'A' | b'b' | b'B' | b'c' | b'C' | b's' | b'S' | b'x' | b'X'
    )
}

const fn has_word_boundary(bytes: &[u8], pos: usize) -> bool {
    pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric()
}

fn match_redaction(text: &str, pos: usize) -> Option<(usize, usize, usize)> {
    if !has_word_boundary(text.as_bytes(), pos) {
        return None;
    }
    match_line_prefix(text, pos)
        .or_else(|| match_bearer(text, pos))
        .or_else(|| match_signature(text, pos))
}

fn match_line_prefix(text: &str, pos: usize) -> Option<(usize, usize, usize)> {
    let tail = text.get(pos..)?;
    let prefix = LINE_PREFIXES
        .into_iter()
        .find(|prefix| starts_ignore_ascii_case(tail, prefix))?;
    let start = line_value_start(text, pos + prefix.len())?;
    let end = line_value_end(text, start);
    Some((start, end, end))
}

fn match_bearer(text: &str, pos: usize) -> Option<(usize, usize, usize)> {
    let tail = text.get(pos..)?;
    if !starts_ignore_ascii_case(tail, "bearer") {
        return None;
    }
    let bytes = text.as_bytes();
    let after = pos + 6;
    if !matches!(bytes.get(after), Some(b' ' | b'\t')) {
        return None;
    }
    let start = skip_hws(bytes, after);
    let end = token_value_end(text, start);
    (start < end).then_some((start, end, end))
}

fn match_signature(text: &str, pos: usize) -> Option<(usize, usize, usize)> {
    let tail = text.get(pos..)?;
    if !starts_ignore_ascii_case(tail, "signature") {
        return None;
    }
    let bytes = text.as_bytes();
    let eq = skip_hws(bytes, pos + 9);
    if bytes.get(eq) != Some(&b'=') {
        return None;
    }
    let cursor = skip_hws(bytes, eq + 1);
    let quote = *bytes.get(cursor)?;
    if matches!(quote, b'"' | b'\'') {
        let start = cursor + 1;
        let end = quoted_value_end(bytes, start, quote);
        let next = if bytes.get(end) == Some(&quote) {
            end + 1
        } else {
            end
        };
        return (start < end).then_some((start, end, next));
    }
    let end = token_value_end(text, cursor);
    (cursor < end).then_some((cursor, end, end))
}

fn starts_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    haystack
        .get(..needle.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(needle))
}

fn skip_hws(bytes: &[u8], mut pos: usize) -> usize {
    while matches!(bytes.get(pos), Some(b' ' | b'\t')) {
        pos += 1;
    }
    pos
}

fn newline_len(bytes: &[u8], pos: usize) -> Option<usize> {
    match bytes.get(pos)? {
        b'\r' if bytes.get(pos + 1) == Some(&b'\n') => Some(2),
        b'\r' | b'\n' => Some(1),
        _ => None,
    }
}

fn after_fold(bytes: &[u8], pos: usize) -> Option<usize> {
    let nl_len = newline_len(bytes, pos)?;
    let after = pos + nl_len;
    matches!(bytes.get(after), Some(b' ' | b'\t')).then_some(after)
}

fn line_value_start(text: &str, rest_start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut pos = skip_hws(bytes, rest_start);
    while let Some(next_pos) = after_fold(bytes, pos) {
        pos = skip_hws(bytes, next_pos);
    }
    let ends_here = pos >= bytes.len() || matches!(bytes[pos], b'\r' | b'\n');
    (!ends_here).then_some(pos)
}

fn line_value_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut pos = start;
    while pos < bytes.len() {
        let Some(nl_len) = newline_len(bytes, pos) else {
            pos += 1;
            continue;
        };
        if matches!(bytes.get(pos + nl_len), Some(b' ' | b'\t')) {
            pos += nl_len;
            continue;
        }
        return pos;
    }
    bytes.len()
}

fn token_value_end(text: &str, start: usize) -> usize {
    text[start..]
        .char_indices()
        .find(|(_, ch)| ch.is_whitespace() || matches!(ch, ',' | ';' | '"' | '\''))
        .map_or(text.len(), |(offset, _)| start + offset)
}

fn quoted_value_end(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut pos = start;
    while pos < bytes.len() {
        let byte = bytes[pos];
        if byte == b'\r' || byte == b'\n' || byte == quote {
            return pos;
        }
        if byte == b'\\' && !matches!(bytes.get(pos + 1), None | Some(b'\r' | b'\n')) {
            pos += 2;
            continue;
        }
        pos += 1;
    }
    bytes.len()
}
