//! The OpenCV and numpy calls the readers use, with the same results.
//!
//! Checked against `cv2`/`numpy` output in `tests/cv_parity.rs`.

/// `cv2.CC_STAT_*` per label: left, top, width, height, area.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Stat {
    pub left: usize,
    pub top: usize,
    pub width: usize,
    pub height: usize,
    pub area: usize,
}

pub struct Components {
    /// Labels including background 0, as `cv2` counts them.
    pub count: usize,
    /// Row-major label image.
    pub labels: Vec<u32>,
    /// One per label, background included.
    pub stats: Vec<Stat>,
}

fn find(parent: &mut [u32], mut x: u32) -> u32 {
    while parent[x as usize] != x {
        parent[x as usize] = parent[parent[x as usize] as usize];
        x = parent[x as usize];
    }
    x
}

/// `cv2.connectedComponentsWithStats(mask, connectivity)`.
///
/// Label numbers follow OpenCV's default algorithms: for 8-connectivity (Spaghetti)
/// components are numbered in the raster order of the 2x2 blocks where they first
/// appear; for 4-connectivity (SAUF) in pixel raster order.
pub fn connected_components(mask: &[bool], width: usize, height: usize, connectivity: u8) -> Components {
    assert!(connectivity == 4 || connectivity == 8);
    assert_eq!(mask.len(), width * height);
    let mut provisional = vec![0u32; width * height];
    let mut parent: Vec<u32> = vec![0];
    for y in 0..height {
        for x in 0..width {
            let i = y * width + x;
            if !mask[i] {
                continue;
            }
            let mut neighbours = [0u32; 4];
            let mut n = 0;
            let mut push = |label: u32| {
                if label != 0 {
                    neighbours[n] = label;
                    n += 1;
                }
            };
            if x > 0 {
                push(provisional[i - 1]);
            }
            if y > 0 {
                push(provisional[i - width]);
                if connectivity == 8 {
                    if x > 0 {
                        push(provisional[i - width - 1]);
                    }
                    if x + 1 < width {
                        push(provisional[i - width + 1]);
                    }
                }
            }
            if n == 0 {
                let label = parent.len() as u32;
                parent.push(label);
                provisional[i] = label;
            } else {
                let mut root = find(&mut parent, neighbours[0]);
                for &other in &neighbours[1..n] {
                    let other = find(&mut parent, other);
                    if other != root {
                        let (low, high) = if other < root { (other, root) } else { (root, other) };
                        parent[high as usize] = low;
                        root = low;
                    }
                }
                provisional[i] = root;
            }
        }
    }
    // Number roots in the order OpenCV's scan meets them.
    let mut first_seen: Vec<Option<(usize, usize)>> = vec![None; parent.len()];
    for y in 0..height {
        for x in 0..width {
            let label = provisional[y * width + x];
            if label == 0 {
                continue;
            }
            let root = find(&mut parent, label) as usize;
            let key = if connectivity == 8 {
                ((y / 2) * width.div_ceil(2) + x / 2, 0)
            } else {
                (y * width + x, 0)
            };
            if first_seen[root].is_none_or(|seen| key < seen) {
                first_seen[root] = Some(key);
            }
        }
    }
    let mut roots: Vec<(usize, usize)> = first_seen
        .iter()
        .enumerate()
        .filter_map(|(root, seen)| seen.map(|key| (key.0, root)))
        .collect();
    roots.sort();
    let mut final_label = vec![0u32; parent.len()];
    for (index, &(_, root)) in roots.iter().enumerate() {
        final_label[root] = index as u32 + 1;
    }
    let count = roots.len() + 1;
    let mut labels = vec![0u32; width * height];
    let mut bounds = vec![(usize::MAX, usize::MAX, 0usize, 0usize, 0usize); count];
    bounds[0] = (usize::MAX, usize::MAX, 0, 0, 0);
    for y in 0..height {
        for x in 0..width {
            let i = y * width + x;
            let label = if provisional[i] == 0 { 0 } else { final_label[find(&mut parent, provisional[i]) as usize] };
            labels[i] = label;
            let b = &mut bounds[label as usize];
            b.0 = b.0.min(x);
            b.1 = b.1.min(y);
            b.2 = b.2.max(x + 1);
            b.3 = b.3.max(y + 1);
            b.4 += 1;
        }
    }
    let stats = bounds
        .iter()
        .map(|&(left, top, right, bottom, area)| {
            if area == 0 {
                Stat::default()
            } else {
                Stat { left, top, width: right - left, height: bottom - top, area }
            }
        })
        .collect();
    Components { count, labels, stats }
}

/// `cv2.dilate(mask, np.ones((kh, kw)))` with the default anchor and border:
/// each output is the max over the kernel window, pixels outside ignored.
pub fn dilate(mask: &[bool], width: usize, height: usize, kernel_width: usize, kernel_height: usize) -> Vec<bool> {
    let (ax, ay) = (kernel_width / 2, kernel_height / 2);
    // Separable: rows, then columns.
    let mut rows = vec![false; width * height];
    for y in 0..height {
        for x in 0..width {
            let from = x.saturating_sub(ax);
            let to = (x + kernel_width - ax).min(width);
            rows[y * width + x] = mask[y * width + from..y * width + to].iter().any(|&m| m);
        }
    }
    let mut out = vec![false; width * height];
    for y in 0..height {
        let from = y.saturating_sub(ay);
        let to = (y + kernel_height - ay).min(height);
        for x in 0..width {
            out[y * width + x] = (from..to).any(|yy| rows[yy * width + x]);
        }
    }
    out
}

/// `cv2.matchTemplate(image, template, cv2.TM_CCOEFF_NORMED)` for multi-channel
/// float images (row-major, `channels` interleaved). Returns the result map,
/// `(width - tw + 1) x (height - th + 1)`, row-major.
pub fn match_template_ccoeff_normed(
    image: &[f32], width: usize, height: usize,
    template: &[f32], tw: usize, th: usize, channels: usize,
) -> Vec<f64> {
    assert!(tw <= width && th <= height);
    let n = (tw * th) as f64;
    let mut tmean = vec![0f64; channels];
    for y in 0..th {
        for x in 0..tw {
            for c in 0..channels {
                tmean[c] += template[(y * tw + x) * channels + c] as f64;
            }
        }
    }
    for m in &mut tmean {
        *m /= n;
    }
    let mut tnorm2 = 0.0;
    for y in 0..th {
        for x in 0..tw {
            for c in 0..channels {
                let d = template[(y * tw + x) * channels + c] as f64 - tmean[c];
                tnorm2 += d * d;
            }
        }
    }
    let tnorm = tnorm2.sqrt();
    let (rw, rh) = (width - tw + 1, height - th + 1);
    let mut out = vec![0.0; rw * rh];
    for oy in 0..rh {
        for ox in 0..rw {
            let mut cross = 0.0;
            let mut sum = vec![0f64; channels];
            let mut sum2 = 0.0;
            for y in 0..th {
                for x in 0..tw {
                    for c in 0..channels {
                        let v = image[((oy + y) * width + ox + x) * channels + c] as f64;
                        let t = template[(y * tw + x) * channels + c] as f64 - tmean[c];
                        cross += v * t;
                        sum[c] += v;
                        sum2 += v * v;
                    }
                }
            }
            let mean_sq: f64 = sum.iter().map(|s| s * s / n).sum();
            let t = (sum2 - mean_sq).max(0.0).sqrt() * tnorm;
            let num = cross;
            out[oy * rw + ox] = if num.abs() < t {
                num / t
            } else if num.abs() < t * 1.125 {
                if num > 0.0 { 1.0 } else { -1.0 }
            } else {
                0.0
            };
        }
    }
    out
}

/// `np.median` of the values (float64; the mean of the middle two for even counts).
pub fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = sorted.len();
    if n == 0 {
        return f64::NAN;
    }
    if n % 2 == 1 { sorted[n / 2] } else { (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0 }
}

/// `np.percentile(values, q)` with numpy's default linear interpolation.
pub fn percentile(values: &[f64], q: f64) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = sorted.len();
    if n == 0 {
        return f64::NAN;
    }
    let position = q / 100.0 * (n - 1) as f64;
    let low = position.floor() as usize;
    let high = (low + 1).min(n - 1);
    let fraction = position - low as f64;
    // numpy's _lerp: a + (b - a) * t, switched to b - (b - a) * (1 - t) for t >= 0.5.
    let (a, b) = (sorted[low], sorted[high]);
    let diff = b - a;
    if fraction >= 0.5 { b - diff * (1.0 - fraction) } else { a + diff * fraction }
}

/// `np.sum` of a contiguous float64 array: numpy's pairwise summation (blocks of 8
/// accumulators up to 128 items, halves above), so near-threshold means match exactly.
pub fn np_sum(values: &[f64]) -> f64 {
    fn pairwise(a: &[f64]) -> f64 {
        let n = a.len();
        if n < 8 {
            let mut res = 0.0;
            for v in a {
                res += v;
            }
            res
        } else if n <= 128 {
            let mut r = [0.0; 8];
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
            pairwise(&a[..n2]) + pairwise(&a[n2..])
        }
    }
    0.0 + pairwise(values)
}

/// `np.mean` of a contiguous float64 array (NaN when empty).
pub fn np_mean(values: &[f64]) -> f64 {
    np_sum(values) / values.len() as f64
}
