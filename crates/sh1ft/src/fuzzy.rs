//! Fuzzy matching for the palette: the query's characters in order, anywhere in the candidate,
//! ranked so word starts and runs of consecutive characters come first.

const MATCH: i32 = 1;
const FIRST: i32 = 8;
const WORD_START: i32 = 6;
const CONSECUTIVE: i32 = 8;
/// One point off for every this many characters of candidate.
const LENGTH_STEP: i32 = 4;

fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// What matching the candidate's character at `j` is worth on its own.
fn bonus(chars: &[char], j: usize) -> i32 {
    let Some(prev) = j.checked_sub(1).map(|p| chars[p]) else {
        return MATCH + FIRST;
    };
    let hump = prev.is_lowercase() && chars[j].is_uppercase();
    if hump || " _-/.:".contains(prev) {
        MATCH + WORD_START
    } else {
        MATCH
    }
}

/// How well `query` matches `candidate`, higher is better; None when it does not match.
pub fn score(query: &str, candidate: &str) -> Option<i32> {
    let q: Vec<char> = query.chars().map(fold).collect();
    let chars: Vec<char> = candidate.chars().collect();
    let folded: Vec<char> = chars.iter().copied().map(fold).collect();
    let n = chars.len();
    if q.len() > n {
        return None;
    }
    // best[j]: the best score with the query so far ending on candidate character j.
    let mut best: Vec<Option<i32>> = (0..n).map(|_| Some(0)).collect();
    for (i, &qc) in q.iter().enumerate() {
        let mut next = vec![None; n];
        // The best of the previous row strictly before j - 1.
        let mut before: Option<i32> = None;
        for j in 0..n {
            let earlier = if i == 0 {
                Some(0)
            } else {
                let run = j
                    .checked_sub(1)
                    .and_then(|k| best[k])
                    .map(|s| s + CONSECUTIVE);
                run.max(before)
            };
            if folded[j] == qc {
                next[j] = earlier.map(|s| s + bonus(&chars, j));
            }
            if i > 0 && j >= 1 {
                before = before.max(best[j - 1]);
            }
        }
        best = next;
    }
    let length = i32::try_from(n).unwrap_or(i32::MAX) / LENGTH_STEP;
    if q.is_empty() {
        return Some(-length);
    }
    best.into_iter().flatten().max().map(|s| s - length)
}

/// The items `query` matches, best first; stable on ties, every item in order for an empty query.
pub fn rank<'a, T>(query: &str, items: &'a [T], text: impl Fn(&T) -> &str) -> Vec<&'a T> {
    if query.is_empty() {
        return items.iter().collect();
    }
    let mut scored: Vec<(i32, &T)> = items
        .iter()
        .filter_map(|item| score(query, text(item)).map(|s| (s, item)))
        .collect();
    scored.sort_by_key(|s| std::cmp::Reverse(s.0));
    scored.into_iter().map(|(_, item)| item).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names<'a>(query: &str, items: &'a [&'a str]) -> Vec<&'a str> {
        rank(query, items, |s| s).into_iter().copied().collect()
    }

    #[test]
    fn subsequence_required() {
        assert!(score("spr", "Split Right").is_some());
        assert!(
            score("SPLIT", "split right").is_some(),
            "case does not matter"
        );
        assert_eq!(score("rs", "Split Right"), None, "in order only");
        assert_eq!(score("splitx", "Split Right"), None);
    }

    #[test]
    fn word_starts_beat_middles() {
        let items = ["Close Pane Right", "Split Right"];
        assert_eq!(names("sr", &items), ["Split Right", "Close Pane Right"]);
        let items = ["Reload Config", "Open Config File"];
        assert_eq!(names("ocf", &items), ["Open Config File", "Reload Config"]);
        assert!(
            score("nt", "newTab") > score("nt", "neat"),
            "camel humps are word starts"
        );
    }

    #[test]
    fn consecutive_beats_scattered() {
        let items = ["Search Pane Lines In Tab", "Split Right"];
        assert_eq!(
            names("split", &items),
            ["Split Right", "Search Pane Lines In Tab"]
        );
    }

    #[test]
    fn empty_query_keeps_order() {
        let items = ["b", "a", "c"];
        assert_eq!(names("", &items), ["b", "a", "c"]);
        let items = ["zoom", "zoom"];
        assert_eq!(names("z", &items).len(), 2);
    }
}
