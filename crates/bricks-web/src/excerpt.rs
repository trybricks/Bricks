//! Excerpts chosen by the search provider (Tavily).
//!
//! Tavily picks up to three chunks per page by meaning, across languages.
//! They are shown as they are: no download and no lexical ranking comes
//! between them and the reader. Under a character budget the first results
//! keep their whole excerpt and the later ones get at least a short one. A
//! chunk already shown for another result (mirrors of the same page) is
//! dropped. Query words only decide which chunk stays when one must go.

use crate::rank::{Fingerprint, tokenize};
use crate::search::SearchHit;
use std::collections::HashSet;

/// What Tavily puts between two chunks of a page.
const SEPARATOR: &str = "[...]";
/// Room kept for each result still to come.
const MIN_CHARS: usize = 300;

/// The excerpt shown for one result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Excerpt {
    pub source_id: String,
    /// Empty when everything was already shown for an earlier result, or when
    /// the budget left no room (`shortened`).
    pub text: String,
    /// Chunks left out or cut by the budget.
    pub shortened: bool,
}

/// Provider text ready to show: no blank lines, and the `\_` that Tavily
/// writes inside identifiers back to `_`.
pub fn clean(text: &str) -> String {
    text.split(['\n', '\r'])
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
        .replace("\\_", "_")
}

/// Share `budget` characters between the excerpts of `hits`, in their order.
pub fn select(query: &str, hits: &[SearchHit], budget: usize) -> Vec<Excerpt> {
    let with_excerpt = hits.iter().filter(|h| h.excerpt.is_some()).count();
    let floor = MIN_CHARS.min(budget / with_excerpt.max(1));
    let terms: HashSet<String> = tokenize(query).into_iter().collect();
    let mut left = budget;
    let mut waiting = with_excerpt;
    let mut shown: Vec<Fingerprint> = Vec::new();
    let mut out = Vec::new();
    for hit in hits {
        let Some(excerpt) = &hit.excerpt else {
            continue;
        };
        waiting -= 1;
        let room = left.saturating_sub(floor * waiting);
        let new: Vec<Fingerprint> = chunks(excerpt)
            .into_iter()
            .map(Fingerprint::new)
            .filter(|c| !shown.iter().any(|s| s.same_content(c)))
            .collect();
        let (kept, text) = fit(&new, &terms, room);
        left = left.saturating_sub(text.chars().count());
        out.push(Excerpt {
            source_id: hit.source_id.clone(),
            text,
            shortened: kept.len() < new.len(),
        });
        // Only what was shown whole may be left out later.
        shown.extend(
            new.into_iter()
                .enumerate()
                .filter(|(i, _)| kept.contains(i))
                .map(|(_, c)| c),
        );
    }
    out
}

/// The chunks of an excerpt. `[...]` separates them only when it stands
/// alone: `let v = [...];` is page text.
fn chunks(excerpt: &str) -> Vec<&str> {
    let alone = |i: usize| {
        let before = excerpt[..i].chars().next_back();
        let after = excerpt[i + SEPARATOR.len()..].chars().next();
        before.is_none_or(char::is_whitespace) && after.is_none_or(char::is_whitespace)
    };
    let mut out = Vec::new();
    let mut start = 0;
    for (i, _) in excerpt.match_indices(SEPARATOR).filter(|(i, _)| alone(*i)) {
        out.push(&excerpt[start..i]);
        start = i + SEPARATOR.len();
    }
    out.push(&excerpt[start..]);
    out.retain(|c| !c.trim().is_empty());
    out.into_iter()
        .map(|c| c.strip_prefix([' ', '\n']).unwrap_or(c).trim_end())
        .collect()
}

/// The chunks shown whole within `room`, and the text in page order. The one
/// sharing the most words with the query comes first; when even that one is
/// too long, its start is shown alone.
fn fit(chunks: &[Fingerprint], terms: &HashSet<String>, room: usize) -> (Vec<usize>, String) {
    let mut order: Vec<usize> = (0..chunks.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(chunks[i].tokens.intersection(terms).count()));
    let mut kept = Vec::new();
    let mut used = 0;
    for &i in &order {
        let text = chunks[i].text;
        let len = text.chars().count();
        if kept.is_empty() {
            if len > room {
                return (kept, cut(text, room));
            }
            used = len;
        } else if used + JOIN.chars().count() + len <= room {
            used += JOIN.chars().count() + len;
        } else {
            continue;
        }
        kept.push(i);
    }
    kept.sort_unstable();
    let text = kept
        .iter()
        .map(|&i| chunks[i].text)
        .collect::<Vec<_>>()
        .join(JOIN);
    (kept, text)
}

const JOIN: &str = "\n[…]\n";

/// The start of `text` within `room` characters, ended on a space.
fn cut(text: &str, room: usize) -> String {
    if room == 0 {
        return String::new();
    }
    let end = crate::char_to_byte(text, room.saturating_sub(1));
    let head = &text[..end];
    let head = head
        .rfind(char::is_whitespace)
        .filter(|&i| i > end / 2)
        .map_or(head, |i| &head[..i]);
    format!("{}…", head.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProviderKind;

    fn hit(n: usize, excerpt: &str) -> SearchHit {
        SearchHit {
            source_id: format!("S{n}"),
            title: format!("T{n}"),
            url: format!("https://e.example/{n}"),
            snippet: String::new(),
            excerpt: (!excerpt.is_empty()).then(|| excerpt.to_string()),
            provider: ProviderKind::Tavily,
            rank: n,
            raw_content: None,
        }
    }

    /// `n` distinct words of nine characters, spaces included.
    fn words(prefix: &str, n: usize) -> String {
        (0..n)
            .map(|i| format!("{prefix}{i:05}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn cleaning_keeps_line_breaks_and_identifiers() {
        assert_eq!(
            clean("set.join\\_next()  \n\n\n  indented\n\nVec<T>\n"),
            "set.join_next()\n  indented\nVec<T>"
        );
    }

    #[test]
    fn everything_is_shown_when_it_fits() {
        let e = select("q", &[hit(1, "one [...] two"), hit(2, "three")], 8000);
        assert_eq!(e[0].text, "one\n[…]\ntwo");
        assert_eq!(e[1].text, "three");
        assert!(e.iter().all(|e| !e.shortened));
    }

    #[test]
    fn first_results_keep_everything_and_later_ones_a_short_part() {
        let hits: Vec<SearchHit> = (1..=8)
            .map(|n| hit(n, &words(&format!("w{n}x"), 270)))
            .collect();
        let e = select("q", &hits, 8000);
        assert_eq!(e.len(), 8);
        assert_eq!(Some(&e[0].text), hits[0].excerpt.as_ref());
        assert!(!e[0].shortened && e[7].shortened);
        assert!(e.iter().all(|e| e.text.chars().count() >= 150));
        let total: usize = e.iter().map(|e| e.text.chars().count()).sum();
        assert!(total <= 8000, "{total}");
    }

    #[test]
    fn the_chunk_with_the_query_words_stays_and_page_order_is_kept() {
        let text = format!(
            "{} [...] {} abort_all [...] {} JoinSet",
            words("aa", 40),
            words("bb", 40),
            words("cc", 40)
        );
        let e = select("JoinSet abort_all", &[hit(1, &text)], 700);
        assert!(e[0].shortened);
        assert!(!e[0].text.contains("aa00000"));
        assert!(e[0].text.find("bb00000") < e[0].text.find("cc00000"));
    }

    #[test]
    fn a_mirror_is_shown_once_but_a_different_number_is_kept() {
        let text = "The set aborts every task when it is dropped, in version 1.40";
        let e = select(
            "q",
            &[
                hit(1, text),
                hit(2, text),
                hit(3, &text.replace("1.40", "1.41")),
            ],
            8000,
        );
        assert!(e[1].text.is_empty() && !e[1].shortened);
        assert!(e[2].text.contains("1.41"));
    }

    #[test]
    fn text_that_was_left_out_is_not_a_duplicate() {
        let (p, q) = (words("pp", 90), words("qq", 90));
        let e = select("q", &[hit(1, &format!("{p} [...] {q}")), hit(2, &q)], 1200);
        assert!(e[0].text.contains("pp00000") && !e[0].text.contains("qq00000"));
        assert!(e[1].text.contains("qq00000"), "{e:?}");
    }

    #[test]
    fn the_best_chunk_is_cut_rather_than_replaced_by_a_small_one() {
        let text = format!(
            "JoinSet abort_all {} [...] Subscribe to our newsletter",
            words("aa", 90)
        );
        let e = select("JoinSet abort_all", &[hit(1, &text)], 300);
        assert!(e[0].text.starts_with("JoinSet abort_all") && e[0].shortened);
        assert!(!e[0].text.contains("newsletter"));
    }

    #[test]
    fn brackets_inside_code_are_not_a_separator() {
        let e = select("q", &[hit(1, "let v: [T] = [...]; done")], 300);
        assert_eq!(e[0].text, "let v: [T] = [...]; done");
    }

    #[test]
    fn small_budgets_and_accents_never_panic() {
        let hits: Vec<SearchHit> = (1..=20).map(|n| hit(n, &"é ü œ ".repeat(n * 50))).collect();
        for budget in [1, 10, 299, 1000] {
            let total: usize = select("été", &hits, budget)
                .iter()
                .map(|e| e.text.chars().count())
                .sum();
            assert!(total <= budget, "{budget}: {total}");
        }
        assert!(select("q", &[hit(1, "")], 100).is_empty());
    }
}
