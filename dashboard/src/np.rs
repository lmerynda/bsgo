//! The numpy semantics the vision modules depend on: boolean masks with numpy slicing,
//! and float reductions in numpy's own summation order.
//!
//! numpy sums a contiguous float array pairwise (blocks of 128, eight accumulators), so
//! `mean`/`std` of non-integer data can differ from a plain loop in the last bit. Readers
//! compare such means with fixed thresholds; these helpers reproduce numpy's order.

/// A 2-D boolean array, row-major (`ndarray` of `bool`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Mask {
    pub width: usize,
    pub height: usize,
    pub data: Vec<bool>,
}

impl Mask {
    pub fn new(width: usize, height: usize) -> Self {
        Mask { width, height, data: vec![false; width * height] }
    }

    pub fn from_fn(width: usize, height: usize, mut f: impl FnMut(usize, usize) -> bool) -> Self {
        let mut data = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                data.push(f(x, y));
            }
        }
        Mask { width, height, data }
    }

    /// Rows of `'1'`/other characters (the calibration files' raster format).
    pub fn from_rows<S: AsRef<str>>(rows: &[S], on: char) -> Self {
        let height = rows.len();
        let width = rows.first().map_or(0, |r| r.as_ref().chars().count());
        let mut data = Vec::with_capacity(width * height);
        for row in rows {
            data.extend(row.as_ref().chars().map(|c| c == on));
        }
        Mask { width, height, data }
    }

    /// A JSON list of row strings of `'1'`/`'0'`.
    pub fn from_json_rows(value: &serde_json::Value) -> Self {
        let rows: Vec<&str> = value.as_array().expect("raster rows").iter().map(|r| r.as_str().unwrap()).collect();
        Mask::from_rows(&rows, '1')
    }

    /// A nested JSON list of 0/1 or booleans (`np.array(t, dtype=bool)`).
    pub fn from_json(value: &serde_json::Value) -> Self {
        let rows = value.as_array().expect("mask rows");
        let height = rows.len();
        let width = rows.first().map_or(0, |r| r.as_array().unwrap().len());
        let mut data = Vec::with_capacity(width * height);
        for row in rows {
            for v in row.as_array().unwrap() {
                data.push(match v {
                    serde_json::Value::Bool(b) => *b,
                    other => other.as_f64().unwrap() != 0.0,
                });
            }
        }
        Mask { width, height, data }
    }

    /// `(height, width)`, numpy's `shape`.
    pub fn shape(&self) -> (usize, usize) {
        (self.height, self.width)
    }

    #[inline]
    pub fn get(&self, y: usize, x: usize) -> bool {
        self.data[y * self.width + x]
    }

    #[inline]
    pub fn set(&mut self, y: usize, x: usize, value: bool) {
        self.data[y * self.width + x] = value;
    }

    pub fn any(&self) -> bool {
        self.data.iter().any(|&v| v)
    }

    pub fn all(&self) -> bool {
        self.data.iter().all(|&v| v)
    }

    pub fn count(&self) -> usize {
        self.data.iter().filter(|&&v| v).count()
    }

    /// `mask.mean()` of a boolean array (NaN when empty, as numpy).
    pub fn mean(&self) -> f64 {
        self.count() as f64 / self.data.len() as f64
    }

    /// `mask[y0:y1, x0:x1]` with numpy's clamping of non-negative bounds.
    pub fn slice(&self, y0: usize, y1: usize, x0: usize, x1: usize) -> Mask {
        let (y1, x1) = (y1.min(self.height), x1.min(self.width));
        let (y0, x0) = (y0.min(y1), x0.min(x1));
        let mut data = Vec::with_capacity((y1 - y0) * (x1 - x0));
        for y in y0..y1 {
            data.extend_from_slice(&self.data[y * self.width + x0..y * self.width + x1]);
        }
        Mask { width: x1 - x0, height: y1 - y0, data }
    }

    pub fn rows(&self, y0: usize, y1: usize) -> Mask {
        self.slice(y0, y1, 0, self.width)
    }

    pub fn columns(&self, x0: usize, x1: usize) -> Mask {
        self.slice(0, self.height, x0, x1)
    }

    /// `mask[y0:y1, x0:x1] = value` (clamped).
    pub fn fill(&mut self, y0: usize, y1: usize, x0: usize, x1: usize, value: bool) {
        for y in y0.min(self.height)..y1.min(self.height) {
            for x in x0.min(self.width)..x1.min(self.width) {
                self.data[y * self.width + x] = value;
            }
        }
    }

    /// `mask.any(0)`: per column.
    pub fn any_columns(&self) -> Vec<bool> {
        let mut out = vec![false; self.width];
        for y in 0..self.height {
            for x in 0..self.width {
                out[x] |= self.data[y * self.width + x];
            }
        }
        out
    }

    /// `mask.any(1)`: per row.
    pub fn any_rows(&self) -> Vec<bool> {
        (0..self.height).map(|y| self.data[y * self.width..(y + 1) * self.width].iter().any(|&v| v)).collect()
    }

    /// `mask.sum(1)` per row.
    pub fn row_counts(&self) -> Vec<usize> {
        (0..self.height).map(|y| self.data[y * self.width..(y + 1) * self.width].iter().filter(|&&v| v).count()).collect()
    }

    /// `mask.sum(0)` per column.
    pub fn column_counts(&self) -> Vec<usize> {
        let mut out = vec![0; self.width];
        for y in 0..self.height {
            for x in 0..self.width {
                out[x] += self.data[y * self.width + x] as usize;
            }
        }
        out
    }

    /// `np.where(mask)`: (ys, xs) in row-major order.
    pub fn where_(&self) -> (Vec<usize>, Vec<usize>) {
        let (mut ys, mut xs) = (Vec::new(), Vec::new());
        for y in 0..self.height {
            for x in 0..self.width {
                if self.data[y * self.width + x] {
                    ys.push(y);
                    xs.push(x);
                }
            }
        }
        (ys, xs)
    }

    /// `mask[ys.min():ys.max()+1, xs.min():xs.max()+1]`, or None when empty.
    pub fn trim(&self) -> Option<Mask> {
        let (ys, xs) = self.where_();
        if xs.is_empty() {
            return None;
        }
        let (y0, y1) = (*ys.iter().min().unwrap(), *ys.iter().max().unwrap() + 1);
        let (x0, x1) = (*xs.iter().min().unwrap(), *xs.iter().max().unwrap() + 1);
        Some(self.slice(y0, y1, x0, x1))
    }

    /// `np.mean(self != other)` for equal shapes.
    pub fn mismatch(&self, other: &Mask) -> f64 {
        assert_eq!(self.shape(), other.shape());
        let differ = self.data.iter().zip(&other.data).filter(|(a, b)| a != b).count();
        differ as f64 / self.data.len() as f64
    }

    pub fn and(&self, other: &Mask) -> Mask {
        Mask { width: self.width, height: self.height, data: self.data.iter().zip(&other.data).map(|(a, b)| *a && *b).collect() }
    }

    pub fn or(&self, other: &Mask) -> Mask {
        Mask { width: self.width, height: self.height, data: self.data.iter().zip(&other.data).map(|(a, b)| *a || *b).collect() }
    }

    pub fn not(&self) -> Mask {
        Mask { width: self.width, height: self.height, data: self.data.iter().map(|a| !a).collect() }
    }

    /// `mask.astype(int).tolist()` as JSON.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::Value::Array(
            (0..self.height)
                .map(|y| serde_json::Value::Array((0..self.width).map(|x| serde_json::Value::from(self.get(y, x) as i64)).collect()))
                .collect(),
        )
    }
}

/// `zip(edges[::2], edges[1::2])` of `np.flatnonzero(np.diff(np.r_[False, occupied, False]))`:
/// the half-open runs of true values.
pub fn runs(occupied: &[bool]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, &v) in occupied.iter().chain(std::iter::once(&false)).enumerate() {
        match (v, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                out.push((s, i));
                start = None;
            }
            _ => {}
        }
    }
    out
}

/// `np.split(values, np.flatnonzero(np.diff(values) > gap) + 1)` for sorted indices.
pub fn split_consecutive(values: &[usize], gap: usize) -> Vec<Vec<usize>> {
    let mut out: Vec<Vec<usize>> = Vec::new();
    for &v in values {
        match out.last_mut() {
            Some(last) if v - *last.last().unwrap() <= gap => last.push(v),
            _ => out.push(vec![v]),
        }
    }
    if out.is_empty() {
        out.push(Vec::new());
    }
    out
}

/// numpy's `pairwise_sum` for float64 (contiguous data).
pub fn pairwise_sum(a: &[f64]) -> f64 {
    let n = a.len();
    if n < 8 {
        let mut res = 0.0;
        for &v in a {
            res += v;
        }
        res
    } else if n <= 128 {
        let mut r = [0f64; 8];
        r.copy_from_slice(&a[..8]);
        let mut i = 8;
        while i < n - (n % 8) {
            for j in 0..8 {
                r[j] += a[i + j];
            }
            i += 8;
        }
        let mut res = ((r[0] + r[1]) + (r[2] + r[3])) + ((r[4] + r[5]) + (r[6] + r[7]));
        while i < n {
            res += a[i];
            i += 1;
        }
        res
    } else {
        let mut n2 = n / 2;
        n2 -= n2 % 8;
        pairwise_sum(&a[..n2]) + pairwise_sum(&a[n2..])
    }
}

/// numpy's `pairwise_sum` for float32.
pub fn pairwise_sum_f32(a: &[f32]) -> f32 {
    let n = a.len();
    if n < 8 {
        let mut res = 0.0f32;
        for &v in a {
            res += v;
        }
        res
    } else if n <= 128 {
        let mut r = [0f32; 8];
        r.copy_from_slice(&a[..8]);
        let mut i = 8;
        while i < n - (n % 8) {
            for j in 0..8 {
                r[j] += a[i + j];
            }
            i += 8;
        }
        let mut res = ((r[0] + r[1]) + (r[2] + r[3])) + ((r[4] + r[5]) + (r[6] + r[7]));
        while i < n {
            res += a[i];
            i += 1;
        }
        res
    } else {
        let mut n2 = n / 2;
        n2 -= n2 % 8;
        pairwise_sum_f32(&a[..n2]) + pairwise_sum_f32(&a[n2..])
    }
}

/// `np.mean` of a float64 array whose sum numpy forms in one pairwise pass.
/// Integer-valued data sums exactly in any order, so this is also numpy's mean of
/// an integer array cast to float64.
pub fn mean(values: &[f64]) -> f64 {
    pairwise_sum(values) / values.len() as f64
}

/// `np.std` (ddof 0) of float64 data: mean, deviations, squares, pairwise sum.
pub fn std(values: &[f64]) -> f64 {
    let m = mean(values);
    let squares: Vec<f64> = values.iter().map(|v| (v - m) * (v - m)).collect();
    (pairwise_sum(&squares) / values.len() as f64).sqrt()
}

/// `np.std` of a float32 array, computed in float32 as numpy does.
pub fn std_f32(values: &[f32]) -> f32 {
    let m = pairwise_sum_f32(values) / values.len() as f32;
    let squares: Vec<f32> = values.iter().map(|v| (v - m) * (v - m)).collect();
    (pairwise_sum_f32(&squares) / values.len() as f32).sqrt()
}

/// Python's float `%`: the result takes the divisor's sign.
pub fn py_mod(x: f64, y: f64) -> f64 {
    let m = x % y;
    if m != 0.0 && ((m < 0.0) != (y < 0.0)) { m + y } else { m }
}

/// `colorsys.rgb_to_hsv` on 0..1 floats.
pub fn colorsys_rgb_to_hsv(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let maxc = r.max(g).max(b);
    let minc = r.min(g).min(b);
    let rangec = maxc - minc;
    let v = maxc;
    if minc == maxc {
        return (0.0, 0.0, v);
    }
    let s = rangec / maxc;
    let rc = (maxc - r) / rangec;
    let gc = (maxc - g) / rangec;
    let bc = (maxc - b) / rangec;
    let h = if r == maxc {
        bc - gc
    } else if g == maxc {
        2.0 + rc - bc
    } else {
        4.0 + gc - rc
    };
    (py_mod(h / 6.0, 1.0), s, v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_and_splits_follow_numpy() {
        assert_eq!(runs(&[false, true, true, false, true]), vec![(1, 3), (4, 5)]);
        assert_eq!(runs(&[]), vec![]);
        assert_eq!(split_consecutive(&[1, 2, 3, 6, 7, 10], 1), vec![vec![1, 2, 3], vec![6, 7], vec![10]]);
        assert_eq!(split_consecutive(&[1, 3, 6], 2), vec![vec![1, 3], vec![6]]);
    }

    #[test]
    fn pairwise_sum_matches_numpy() {
        // np.sum(np.full(1000, 0.1)) == 100.00000000000001; a plain loop gives 99.9999999999986.
        assert_eq!(pairwise_sum(&vec![0.1; 1000]), 100.00000000000001);
        assert_eq!(py_mod(-0.25, 1.0), 0.75);
    }
}
