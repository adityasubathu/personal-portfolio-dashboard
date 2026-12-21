//! `difflib.SequenceMatcher(None, a, b).ratio()`, ported by hand: the same longest-match
//! recursion, tie-breaking and "popular element" heuristic (`autojunk`), over Unicode code points
//! as Python iterates a `str`.

use std::collections::HashMap;

/// `SequenceMatcher(None, a, b).ratio()`: `2.0 * M / T`, where `M` is the number of characters in
/// the matching blocks and `T` the total length of both strings (1.0 when both are empty).
pub fn ratio(a: &str, b: &str) -> f64 {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let matches = Matcher::new(&a, &b).matching_characters();
    calculate_ratio(matches, a.len() + b.len())
}

/// `_calculate_ratio`.
fn calculate_ratio(matches: usize, length: usize) -> f64 {
    if length == 0 {
        return 1.0;
    }
    2.0 * matches as f64 / length as f64
}

/// `real_quick_ratio()` and `quick_ratio()` of `SequenceMatcher(None, a, b)`: cheap upper bounds
/// on `ratio`, built once for `a` and checked against many `b`.
pub struct UpperBounds {
    len: usize,
    counts: HashMap<char, usize>,
}

impl UpperBounds {
    pub fn new(a: &str) -> Self {
        let mut counts: HashMap<char, usize> = HashMap::new();
        let mut len = 0;
        for c in a.chars() {
            *counts.entry(c).or_default() += 1;
            len += 1;
        }
        Self { len, counts }
    }

    /// The bound from the lengths alone.
    pub fn real_quick_ratio(&self, b: &str) -> f64 {
        let b_len = b.chars().count();
        calculate_ratio(self.len.min(b_len), self.len + b_len)
    }

    /// The bound from the characters both strings share, ignoring order.
    pub fn quick_ratio(&self, b: &str) -> f64 {
        let mut avail = self.counts.clone();
        let mut matches = 0;
        let mut b_len = 0;
        for c in b.chars() {
            b_len += 1;
            if let Some(n) = avail.get_mut(&c)
                && *n > 0
            {
                *n -= 1;
                matches += 1;
            }
        }
        calculate_ratio(matches, self.len + b_len)
    }
}

struct Matcher<'a> {
    a: &'a [char],
    b: &'a [char],
    /// `b2j`: each character of `b` to its indices, popular characters removed.
    b2j: HashMap<char, Vec<usize>>,
}

impl<'a> Matcher<'a> {
    /// `__chain_b`: with `autojunk` (the default) and `len(b) >= 200`, a character that appears
    /// more than `len(b) // 100 + 1` times is "popular" and dropped from `b2j`. There is no
    /// `isjunk`, so nothing is junk.
    fn new(a: &'a [char], b: &'a [char]) -> Self {
        let mut b2j: HashMap<char, Vec<usize>> = HashMap::new();
        for (i, &c) in b.iter().enumerate() {
            b2j.entry(c).or_default().push(i);
        }
        let n = b.len();
        if n >= 200 {
            let ntest = n / 100 + 1;
            b2j.retain(|_, indices| indices.len() <= ntest);
        }
        Self { a, b, b2j }
    }

    /// `find_longest_match(alo, ahi, blo, bhi)`: the longest matching block, earliest in `a`
    /// and then in `b` on ties, extended over equal neighbours that `b2j` left out.
    fn find_longest_match(
        &self,
        alo: usize,
        ahi: usize,
        blo: usize,
        bhi: usize,
    ) -> (usize, usize, usize) {
        let (a, b) = (self.a, self.b);
        let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0);
        let mut j2len: HashMap<usize, usize> = HashMap::new();
        for (i, c) in a.iter().enumerate().take(ahi).skip(alo) {
            let mut newj2len: HashMap<usize, usize> = HashMap::new();
            if let Some(indices) = self.b2j.get(c) {
                for &j in indices {
                    if j < blo {
                        continue;
                    }
                    if j >= bhi {
                        break;
                    }
                    let k = j
                        .checked_sub(1)
                        .and_then(|prev| j2len.get(&prev))
                        .copied()
                        .unwrap_or(0)
                        + 1;
                    newj2len.insert(j, k);
                    if k > bestsize {
                        besti = i + 1 - k;
                        bestj = j + 1 - k;
                        bestsize = k;
                    }
                }
            }
            j2len = newj2len;
        }
        while besti > alo && bestj > blo && a[besti - 1] == b[bestj - 1] {
            besti -= 1;
            bestj -= 1;
            bestsize += 1;
        }
        while besti + bestsize < ahi
            && bestj + bestsize < bhi
            && a[besti + bestsize] == b[bestj + bestsize]
        {
            bestsize += 1;
        }
        (besti, bestj, bestsize)
    }

    /// The total size of `get_matching_blocks()` (the blocks themselves are not needed for
    /// `ratio`, and merging adjacent blocks does not change their total).
    fn matching_characters(&self) -> usize {
        let mut total = 0;
        let mut queue = vec![(0, self.a.len(), 0, self.b.len())];
        while let Some((alo, ahi, blo, bhi)) = queue.pop() {
            let (i, j, k) = self.find_longest_match(alo, ahi, blo, bhi);
            if k == 0 {
                continue;
            }
            total += k;
            if alo < i && blo < j {
                queue.push((alo, i, blo, j));
            }
            if i + k < ahi && j + k < bhi {
                queue.push((i + k, ahi, j + k, bhi));
            }
        }
        total
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize)]
    struct Case {
        a: String,
        b: String,
        ratio: f64,
    }

    /// `tests/fixtures/seqmatch/ratios.json`: pairs of normalised company names (holding names
    /// from OpenFin disclosures against AMFI's list) and synthetic edge cases, with the ratio
    /// CPython's `SequenceMatcher` computed for each.
    #[test]
    fn matches_python_ratios() {
        let text = include_str!("../../tests/fixtures/seqmatch/ratios.json");
        let cases: Vec<Case> = serde_json::from_str(text).unwrap();
        assert!(cases.len() >= 50, "{} cases", cases.len());
        for case in cases {
            assert_eq!(
                ratio(&case.a, &case.b).to_bits(),
                case.ratio.to_bits(),
                "{:?} vs {:?}",
                case.a,
                case.b
            );
        }
    }

    #[test]
    fn edge_cases() {
        assert_eq!(ratio("", ""), 1.0);
        assert_eq!(ratio("abc", ""), 0.0);
        assert_eq!(ratio("abcd", "bcde"), 0.75);
    }

    #[test]
    fn upper_bounds_match_python() {
        let cases = [
            ("abcd", "bcde", 1.0, 0.75),
            ("abc", "", 0.0, 0.0),
            ("", "", 1.0, 1.0),
            ("hello", "olleh", 1.0, 1.0),
        ];
        for (a, b, real_quick, quick) in cases {
            let bounds = UpperBounds::new(a);
            assert_eq!(bounds.real_quick_ratio(b), real_quick, "{a:?} vs {b:?}");
            assert_eq!(bounds.quick_ratio(b), quick, "{a:?} vs {b:?}");
        }
    }

    #[test]
    fn upper_bounds_never_below_ratio() {
        let text = include_str!("../../tests/fixtures/seqmatch/ratios.json");
        let cases: Vec<Case> = serde_json::from_str(text).unwrap();
        for case in cases {
            let bounds = UpperBounds::new(&case.a);
            let real_quick = bounds.real_quick_ratio(&case.b);
            let quick = bounds.quick_ratio(&case.b);
            assert!(
                real_quick >= quick && quick >= case.ratio,
                "{:?} vs {:?}: {real_quick} {quick} {}",
                case.a,
                case.b,
                case.ratio
            );
        }
    }
}
