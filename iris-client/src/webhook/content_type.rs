#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::Entry;

use crate::mime::consume_token;

type Consumed<'a> = (Cow<'a, str>, &'a str);

const fn is_qdtext(character: char) -> bool {
    matches!(character, '\t' | ' ' | '!' | '#'..='[' | ']'..='~') || !character.is_ascii()
}

const fn is_quoted_pair_char(character: char) -> bool {
    matches!(character, '\t' | ' ' | '!'..='~') || !character.is_ascii()
}

fn consume_escaped(quoted: &str, prefix_end: usize) -> Option<Consumed<'_>> {
    let mut value = quoted[..prefix_end].to_owned();
    let mut characters = quoted[prefix_end..].char_indices();
    while let Some((offset, character)) = characters.next() {
        match character {
            '"' => return Some((Cow::Owned(value), &quoted[prefix_end + offset + 1..])),
            '\\' => {
                let (_, next) = characters.next()?;
                if !is_quoted_pair_char(next) {
                    return None;
                }
                value.push(next);
            }
            ch if is_qdtext(ch) => value.push(ch),
            _ => return None,
        }
    }
    None
}

fn consume_quoted(quoted: &str) -> Option<Consumed<'_>> {
    for (index, character) in quoted.char_indices() {
        match character {
            '"' => return Some((Cow::Borrowed(&quoted[..index]), &quoted[index + 1..])),
            '\\' => return consume_escaped(quoted, index),
            ch if is_qdtext(ch) => {}
            _ => return None,
        }
    }
    None
}

fn consume_value(value: &str) -> Option<Consumed<'_>> {
    if let Some(quoted) = value.strip_prefix('"') {
        return consume_quoted(quoted);
    }
    let (token, rest) = consume_token(value);
    (!token.is_empty()).then_some((Cow::Borrowed(token), rest))
}

struct Parameter<'a> {
    name: &'a str,
    value: Cow<'a, str>,
    rest: &'a str,
}

fn consume_parameter(value: &str) -> Option<Parameter<'_>> {
    let rest = value.trim_start().strip_prefix(';')?.trim_start();
    let (name, rest) = consume_token(rest);
    if name.is_empty() {
        return None;
    }
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    let (value, rest) = consume_value(rest)?;
    Some(Parameter { name, value, rest })
}

fn insert_parameter<'a>(
    seen: &mut HashMap<String, Cow<'a, str>>,
    parameter: Parameter<'a>,
) -> bool {
    match seen.entry(parameter.name.to_ascii_lowercase()) {
        Entry::Occupied(earlier) => *earlier.get() == parameter.value,
        Entry::Vacant(slot) => {
            slot.insert(parameter.value);
            true
        }
    }
}

fn valid_parameters(parameters: &str) -> bool {
    let rest = parameters.trim_start();
    if rest.is_empty() {
        return true;
    }
    let Some(first) = consume_parameter(rest) else {
        return rest.trim() == ";";
    };
    let rest = first.rest.trim_start();
    if rest.is_empty() {
        return true;
    }
    let Some(second) = consume_parameter(rest) else {
        return rest.trim() == ";";
    };
    let mut rest = second.rest.trim_start();
    if rest.is_empty() {
        return !first.name.eq_ignore_ascii_case(second.name) || first.value == second.value;
    }
    let mut seen = HashMap::new();
    let _ = insert_parameter(&mut seen, first);
    if !insert_parameter(&mut seen, second) {
        return false;
    }
    while !rest.is_empty() {
        let Some(parameter) = consume_parameter(rest) else {
            return rest.trim_end() == ";";
        };
        rest = parameter.rest.trim_start();
        if !insert_parameter(&mut seen, parameter) {
            return false;
        }
    }
    true
}

pub(super) fn is_json(value: &str) -> bool {
    const JSON: &str = "application/json";
    let Some((base, rest)) = value.trim_start().split_at_checked(JSON.len()) else {
        return false;
    };
    base.eq_ignore_ascii_case(JSON) && valid_parameters(rest)
}
