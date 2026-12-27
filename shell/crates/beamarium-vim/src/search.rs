//! Literal search with smartcase. No regex: `/foo.bar` looks for those exact chars.

use std::ops::Range;

use ropey::Rope;

use crate::Search;
use crate::text::is_word;

impl Search {
    pub(crate) fn typed(pattern: String, forward: bool) -> Search {
        let case_sensitive = pattern.chars().any(char::is_uppercase);
        Search {
            pattern,
            forward,
            whole_word: false,
            case_sensitive,
        }
    }
}

pub(crate) fn matches(hay: &str, s: &Search) -> Vec<Range<usize>> {
    if s.pattern.is_empty() {
        return Vec::new();
    }
    let found: Vec<Range<usize>> = if s.case_sensitive {
        hay.match_indices(s.pattern.as_str())
            .map(|(i, m)| i..i + m.len())
            .collect()
    } else {
        let mut out = Vec::new();
        let mut i = 0;
        while i < hay.len() {
            match match_fold(&hay[i..], &s.pattern) {
                Some(n) => {
                    out.push(i..i + n);
                    i += n;
                }
                None => i += hay[i..].chars().next().map_or(1, char::len_utf8),
            }
        }
        out
    };
    if !s.whole_word {
        return found;
    }
    found
        .into_iter()
        .filter(|r| {
            let before = hay[..r.start].chars().next_back();
            let after = hay[r.end..].chars().next();
            !before.is_some_and(is_word) && !after.is_some_and(is_word)
        })
        .collect()
}

/// Length in `hay` of a case-insensitive match of `pat` at its start.
fn match_fold(hay: &str, pat: &str) -> Option<usize> {
    let mut h = hay.char_indices();
    for p in pat.chars() {
        let (_, c) = h.next()?;
        if !c.to_lowercase().eq(p.to_lowercase()) {
            return None;
        }
    }
    Some(h.next().map_or(hay.len(), |(i, _)| i))
}

/// The start of the `count`th match after (or before) `from`, wrapping around the text.
pub(crate) fn find(
    t: &Rope,
    s: &Search,
    from: usize,
    forward: bool,
    count: usize,
) -> Option<usize> {
    let starts: Vec<usize> = matches(&t.to_string(), s)
        .into_iter()
        .map(|r| r.start)
        .collect();
    if starts.is_empty() {
        return None;
    }
    let mut pos = from;
    for _ in 0..count {
        pos = if forward {
            let i = starts.partition_point(|&m| m <= pos);
            starts[i % starts.len()]
        } else {
            let i = starts.partition_point(|&m| m < pos);
            starts[(i + starts.len() - 1) % starts.len()]
        };
    }
    Some(pos)
}
