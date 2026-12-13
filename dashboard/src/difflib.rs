//! Python's `difflib.SequenceMatcher(None, a, b).ratio()` over characters.
//!
//! Exact for `b` under 200 items (Python's autojunk "popular" pruning starts at 200),
//! which covers every sector name and HUD read it is used on; `ratio` refuses longer `b`
//! rather than guess.

use std::collections::HashMap;

struct Matcher {
    a: Vec<char>,
    b: Vec<char>,
    b2j: HashMap<char, Vec<usize>>,
}

impl Matcher {
    fn new(a: &str, b: &str) -> Self {
        let a: Vec<char> = a.chars().collect();
        let b: Vec<char> = b.chars().collect();
        assert!(b.len() < 200, "difflib autojunk is not ported (b has {} items)", b.len());
        let mut b2j: HashMap<char, Vec<usize>> = HashMap::new();
        for (j, c) in b.iter().enumerate() {
            b2j.entry(*c).or_default().push(j);
        }
        Matcher { a, b, b2j }
    }

    /// `find_longest_match(alo, ahi, blo, bhi)` with no junk: the earliest longest block.
    fn longest(&self, alo: usize, ahi: usize, blo: usize, bhi: usize) -> (usize, usize, usize) {
        let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0);
        let mut j2len: HashMap<usize, usize> = HashMap::new();
        for i in alo..ahi {
            let mut newj2len: HashMap<usize, usize> = HashMap::new();
            if let Some(js) = self.b2j.get(&self.a[i]) {
                for &j in js {
                    if j < blo {
                        continue;
                    }
                    if j >= bhi {
                        break;
                    }
                    let k = if j > 0 { j2len.get(&(j - 1)).copied().unwrap_or(0) } else { 0 } + 1;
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
        (besti, bestj, bestsize)
    }

    fn matched(&self) -> usize {
        let mut queue = vec![(0, self.a.len(), 0, self.b.len())];
        let mut total = 0;
        while let Some((alo, ahi, blo, bhi)) = queue.pop() {
            let (i, j, k) = self.longest(alo, ahi, blo, bhi);
            if k > 0 {
                total += k;
                if alo < i && blo < j {
                    queue.push((alo, i, blo, j));
                }
                if i + k < ahi && j + k < bhi {
                    queue.push((i + k, ahi, j + k, bhi));
                }
            }
        }
        total
    }
}

/// `SequenceMatcher(None, a, b).ratio()`: 2 * matches / total length (1.0 for two empties).
pub fn ratio(a: &str, b: &str) -> f64 {
    let matcher = Matcher::new(a, b);
    let length = matcher.a.len() + matcher.b.len();
    if length == 0 {
        return 1.0;
    }
    2.0 * matcher.matched() as f64 / length as f64
}

#[cfg(test)]
mod tests {
    use super::ratio;

    #[test]
    fn ratios_match_python() {
        // Values printed by Python 3's difflib.SequenceMatcher(None, a, b).ratio().
        assert_eq!(ratio("abcd", "bcde"), 0.75);
        assert_eq!(ratio("HIR", "HATIR"), 0.75);
        assert_eq!(ratio("", ""), 1.0);
        assert_eq!(ratio("", "ABC"), 0.0);
        assert_eq!(ratio("NUNINN", "MUNINN"), 2.0 * 5.0 / 12.0);
        assert_eq!(ratio("qabxcd", "abycdf"), 2.0 * 4.0 / 12.0);
        assert_eq!(ratio("b\u{e9}ta", "beta"), 0.75);
    }
}
