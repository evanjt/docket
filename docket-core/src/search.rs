const STOP: &[&str] = &[
    "the", "a", "an", "and", "or", "of", "to", "in", "on", "for", "with", "is", "are", "was",
    "were", "be", "by", "at", "as", "it", "its", "this", "that", "from", "not", "no", "but", "if",
    "so", "than", "then", "when", "which", "who", "what", "into", "over", "under", "one", "two",
];

fn quoted(term: &str) -> String {
    format!("\"{}\"", term.replace('"', "\"\""))
}

/// The index tokens of one typed word: separators split it, and what a `to_tsquery` text could
/// not hold is left out. Parts of a path or a host stay joined by dots.
fn parts(word: &str) -> Vec<String> {
    word.split(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '_' | '-')))
        .map(|p| p.trim_matches(|c| matches!(c, '.' | '-')))
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

/// A `to_tsquery` text for what is typed: every word required, each as the phrase of its parts,
/// and the last as a prefix so a half-typed word finds its items. `None` when there are no words.
#[must_use]
pub fn fts_query(text: &str) -> Option<String> {
    let mut words: Vec<Vec<String>> = text
        .split_whitespace()
        .map(parts)
        .filter(|w| !w.is_empty())
        .collect();
    let last = words.pop()?;
    let mut out: Vec<String> = words.iter().map(|w| w.join(" <-> ")).collect();
    out.push(format!("{}:*", last.join(" <-> ")));
    Some(out.join(" & "))
}

/// The id a query names when it is one id and nothing else, in any case.
#[must_use]
pub fn id_of(text: &str) -> Option<String> {
    let id = text.trim().to_uppercase();
    is_id(&id).then_some(id)
}

/// An FTS5 query matching any of the terms.
#[must_use]
pub fn any_of(terms: &[String]) -> String {
    terms
        .iter()
        .map(|t| quoted(t))
        .collect::<Vec<_>>()
        .join(" OR ")
}

/// An id: one to three capitals and a number.
#[must_use]
pub fn is_id(text: &str) -> bool {
    let letters = text.bytes().take_while(u8::is_ascii_uppercase).count();
    (1..=3).contains(&letters)
        && text.len() > letters
        && text.bytes().skip(letters).all(|b| b.is_ascii_digit())
}

/// Words of at least four characters in a title, stop words aside.
fn title_words(title: &str) -> Vec<String> {
    let chars: Vec<char> = title.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_ascii_alphabetic() {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < chars.len()
            && (chars[j].is_ascii_alphanumeric() || chars[j] == '_' || chars[j] == '\'')
        {
            j += 1;
        }
        if j - i >= 4 {
            let word: String = chars[i..j].iter().collect();
            if !STOP.contains(&word.to_lowercase().as_str()) {
                out.push(word);
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

/// Backticked symbols in a body, each cut to its last path segment; ids are skipped.
fn body_symbols(body: &str) -> Vec<String> {
    let chars: Vec<char> = body.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '`'
            || !chars
                .get(i + 1)
                .is_some_and(|c| c.is_ascii_alphabetic() || *c == '_')
        {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < chars.len()
            && (chars[j].is_ascii_alphanumeric() || matches!(chars[j], '_' | '.' | ':'))
        {
            j += 1;
        }
        if chars.get(j) != Some(&'`') {
            i += 1;
            continue;
        }
        let sym: String = chars[i + 1..j].iter().collect();
        if !is_id(&sym) {
            let last = sym.rsplit('.').next().unwrap_or_default();
            out.push(last.rsplit("::").next().unwrap_or_default().to_string());
        }
        i = j + 1;
    }
    out
}

/// The terms an item is close to another by: its title's words, the files it cites, its symbols.
#[must_use]
pub fn similar_terms(title: &str, cited_paths: &[String], body: &str) -> Vec<String> {
    let mut terms = title_words(title);
    terms.extend(
        cited_paths
            .iter()
            .map(|p| p.rsplit('/').next().unwrap_or_default().to_string()),
    );
    terms.extend(body_symbols(body));
    let mut seen = std::collections::HashSet::new();
    terms
        .into_iter()
        .filter(|t| {
            let k = t.to_lowercase();
            k.chars().count() > 2 && seen.insert(k)
        })
        .take(30)
        .collect()
}

/// The lexemes of a `tsquery` text, negated ones left out, and whether the last carries the
/// prefix mark `:*`.
#[must_use]
pub fn query_terms(tsquery: &str) -> (Vec<String>, bool) {
    let chars: Vec<char> = tsquery.chars().collect();
    let mut terms = Vec::new();
    let mut prefix = false;
    let mut negated = false;
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '!' => {
                negated = true;
                i += 1;
            }
            '\'' => {
                let mut term = String::new();
                i += 1;
                while i < chars.len() {
                    if chars[i] == '\'' {
                        if chars.get(i + 1) == Some(&'\'') {
                            term.push('\'');
                            i += 2;
                            continue;
                        }
                        break;
                    }
                    term.push(chars[i]);
                    i += 1;
                }
                i += 1;
                let mut marked = false;
                if chars.get(i) == Some(&':') {
                    i += 1;
                    while i < chars.len() && matches!(chars[i], '*' | 'A'..='D') {
                        marked |= chars[i] == '*';
                        i += 1;
                    }
                }
                if !negated {
                    terms.push(term);
                    prefix = marked;
                }
                negated = false;
            }
            c => {
                negated = negated && c.is_whitespace();
                i += 1;
            }
        }
    }
    (terms, prefix)
}

/// How many words a snippet holds at most.
const SNIPPET_WORDS: usize = 12;

/// A cut of `body` for a search hit: the first window of at most twelve words holding the most
/// of the query's `terms`, the matched words in brackets. Words are runs of letters and digits,
/// compared case-folded, and the last term also matches a longer word when `last_is_prefix`. A
/// body with no match opens with its first words.
#[must_use]
pub fn snippet(body: &str, terms: &[String], last_is_prefix: bool) -> String {
    let wanted: Vec<(String, bool)> = terms
        .iter()
        .enumerate()
        .flat_map(|(n, term)| {
            let parts: Vec<String> = term
                .split(|c: char| !c.is_alphanumeric())
                .filter(|p| !p.is_empty())
                .map(str::to_lowercase)
                .collect();
            let last = parts.len().saturating_sub(1);
            parts
                .into_iter()
                .enumerate()
                .map(move |(k, part)| (part, last_is_prefix && n + 1 == terms.len() && k == last))
        })
        .collect();
    let mut words: Vec<(usize, usize, Option<usize>)> = Vec::new();
    let mut start = None;
    for (at, c) in body
        .char_indices()
        .chain(std::iter::once((body.len(), ' ')))
    {
        match (start, c.is_alphanumeric()) {
            (None, true) => start = Some(at),
            (Some(from), false) => {
                let word = body[from..at].to_lowercase();
                let hit = wanted.iter().position(|(t, prefix)| {
                    word == *t || (*prefix && word.starts_with(t.as_str()))
                });
                words.push((from, at, hit));
                start = None;
            }
            _ => {}
        }
    }
    let Some(first) = words.iter().position(|w| w.2.is_some()) else {
        return words
            .get(..SNIPPET_WORDS.min(words.len()))
            .and_then(|w| Some(&body[w.first()?.0..w.last()?.1]))
            .unwrap_or_default()
            .to_string();
    };
    let distinct = |from: usize| {
        let mut seen: Vec<usize> = words[from..(from + SNIPPET_WORDS).min(words.len())]
            .iter()
            .filter_map(|w| w.2)
            .collect();
        seen.sort_unstable();
        seen.dedup();
        seen.len()
    };
    let mut best = (distinct(first), first);
    for (from, word) in words.iter().enumerate().skip(first + 1) {
        if word.2.is_some() {
            let n = distinct(from);
            if n > best.0 {
                best = (n, from);
            }
        }
    }
    let window = &words[best.1..(best.1 + SNIPPET_WORDS).min(words.len())];
    let mut out = String::new();
    let mut at = window[0].0;
    for (from, to, hit) in window {
        out.push_str(&body[at..*from]);
        if hit.is_some() {
            out.push('[');
        }
        out.push_str(&body[*from..*to]);
        if hit.is_some() {
            out.push(']');
        }
        at = *to;
    }
    out
}

#[cfg(test)]
#[path = "tests/search.rs"]
mod tests;
