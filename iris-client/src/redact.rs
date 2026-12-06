#[cfg(test)]
mod tests;

const LINE_PREFIXES: [&str; 6] = [
    "authorization:",
    "x-iris-secret:",
    "x-iris-token:",
    "x-api-key:",
    "cookie:",
    "set-cookie:",
];

const TOKEN_PREFIXES: [&str; 2] = ["bearer ", "signature="];

pub fn redact(text: &str) -> String {
    let mut output = text.to_owned();
    for prefix in LINE_PREFIXES {
        output = redact_prefix(output, prefix, true);
    }
    for prefix in TOKEN_PREFIXES {
        output = redact_prefix(output, prefix, false);
    }
    output
}

const fn ends_value(character: char, whole_line: bool) -> bool {
    if whole_line {
        return character == '\r' || character == '\n';
    }
    character.is_whitespace() || matches!(character, ',' | ';' | '"' | '\'')
}

fn skip_blanks(text: &str, from: usize) -> usize {
    text.len() - text[from..].trim_start_matches([' ', '\t']).len()
}

fn line_value_start(text: &str, rest_start: usize) -> Option<usize> {
    let mut position = skip_blanks(text, rest_start);
    let folded = ["\r\n", "\n", "\r"]
        .into_iter()
        .find_map(|newline| text[position..].strip_prefix(newline));
    if let Some(next) = folded {
        if !next.starts_with([' ', '\t']) {
            return None;
        }
        position = skip_blanks(text, text.len() - next.len());
    }
    let ends_here = text[position..].is_empty() || text[position..].starts_with(['\r', '\n']);
    (!ends_here).then_some(position)
}

fn redact_prefix(mut text: String, prefix: &str, whole_line: bool) -> String {
    let mut lower = text.to_ascii_lowercase();
    let mut search_from = 0;
    loop {
        let Some(found) = lower[search_from..].find(prefix) else {
            return text;
        };
        let rest_start = search_from + found + prefix.len();
        let value_start = if whole_line {
            line_value_start(&text, rest_start)
        } else {
            text[rest_start..]
                .find(|character: char| !character.is_whitespace())
                .map(|offset| rest_start + offset)
        };
        let Some(value_start) = value_start else {
            search_from = rest_start;
            continue;
        };
        let value_end = text[value_start..]
            .find(|character| ends_value(character, whole_line))
            .map_or(text.len(), |offset| value_start + offset);
        text.replace_range(value_start..value_end, "***");
        lower.replace_range(value_start..value_end, "***");
        search_from = (value_start + 3).min(text.len());
    }
}
