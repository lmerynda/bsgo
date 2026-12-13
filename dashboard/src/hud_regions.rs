//! Shared pixel geometry helpers, independent of game actions and target type (`hud_regions.py`).

/// Merge near-identical region proposals without inventing coordinates: sorted,
/// deduplicated, and a box within `tolerance` of a kept one on every coordinate is dropped.
pub fn unique_boxes<const N: usize>(boxes: &[[i64; N]], tolerance: i64) -> Vec<[i64; N]> {
    let mut sorted = boxes.to_vec();
    sorted.sort();
    sorted.dedup();
    let mut unique: Vec<[i64; N]> = Vec::new();
    for b in sorted {
        if !unique.iter().any(|old| b.iter().zip(old).map(|(a, o)| (a - o).abs()).max().unwrap_or(0) <= tolerance) {
            unique.push(b);
        }
    }
    unique
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_near_duplicates_keeping_the_first_sorted() {
        let boxes = [[10, 10, 20, 20], [11, 9, 21, 22], [10, 10, 20, 20], [40, 0, 50, 5]];
        assert_eq!(unique_boxes(&boxes, 2), vec![[10, 10, 20, 20], [40, 0, 50, 5]]);
        assert_eq!(unique_boxes::<4>(&[], 2), Vec::<[i64; 4]>::new());
    }
}
