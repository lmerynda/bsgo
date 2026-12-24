//! Pillow operations the readers depend on, reimplemented to give Pillow's exact bytes.
//!
//! Glyph and icon matching scores are compared with fixed thresholds, so a resampler
//! that differs from Pillow by one grey level can flip a read. Everything here works on
//! 8-bit planes (Pillow modes `L` and each band of `RGB`) and is checked against Pillow
//! output in `tests/pil_parity.rs`.

use image::{GrayImage, RgbImage};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Nearest,
    Box,
    Bilinear,
    Bicubic,
}

const PRECISION_BITS: u32 = 32 - 8 - 2;

fn support(filter: Filter) -> f64 {
    match filter {
        Filter::Nearest => 0.0,
        Filter::Box => 0.5,
        Filter::Bilinear => 1.0,
        Filter::Bicubic => 2.0,
    }
}

fn weight(filter: Filter, x: f64) -> f64 {
    match filter {
        Filter::Nearest => unreachable!(),
        Filter::Box => {
            if x > -0.5 && x <= 0.5 { 1.0 } else { 0.0 }
        }
        Filter::Bilinear => {
            let x = x.abs();
            if x < 1.0 { 1.0 - x } else { 0.0 }
        }
        Filter::Bicubic => {
            let a = -0.5;
            let x = x.abs();
            if x < 1.0 {
                ((a + 2.0) * x - (a + 3.0)) * x * x + 1.0
            } else if x < 2.0 {
                (((x - 5.0) * x + 8.0) * x - 4.0) * a
            } else {
                0.0
            }
        }
    }
}

/// Pillow's `precompute_coeffs` + `normalize_coeffs_8bpc`: per output index, the
/// first input index and fixed-point weights.
fn coefficients(in_size: usize, in0: f64, in1: f64, out_size: usize, filter: Filter) -> Vec<(usize, Vec<i32>)> {
    let scale = (in1 - in0) / out_size as f64;
    let filterscale = scale.max(1.0);
    let support = support(filter) * filterscale;
    let mut out = Vec::with_capacity(out_size);
    for xx in 0..out_size {
        let center = in0 + (xx as f64 + 0.5) * scale;
        let ss = 1.0 / filterscale;
        let xmin = ((center - support + 0.5) as i64).max(0) as usize;
        let xmax = (((center + support + 0.5) as i64).min(in_size as i64) - xmin as i64).max(0) as usize;
        let mut k: Vec<f64> = (0..xmax)
            .map(|x| weight(filter, (x as f64 + xmin as f64 - center + 0.5) * ss))
            .collect();
        let ww: f64 = k.iter().sum();
        if ww != 0.0 {
            for w in &mut k {
                *w /= ww;
            }
        }
        let fixed = k
            .iter()
            .map(|&w| {
                let scaled = w * (1u32 << PRECISION_BITS) as f64;
                if w < 0.0 { (-0.5 + scaled) as i32 } else { (0.5 + scaled) as i32 }
            })
            .collect();
        out.push((xmin, fixed));
    }
    out
}

fn clip8(value: i64) -> u8 {
    (value >> PRECISION_BITS).clamp(0, 255) as u8
}

/// One 8-bit plane, row-major.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plane {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

impl Plane {
    pub fn new(width: usize, height: usize) -> Self {
        Plane { width, height, data: vec![0; width * height] }
    }

    pub fn from_gray(image: &GrayImage) -> Self {
        Plane { width: image.width() as usize, height: image.height() as usize, data: image.as_raw().clone() }
    }

    pub fn to_gray(&self) -> GrayImage {
        GrayImage::from_raw(self.width as u32, self.height as u32, self.data.clone()).unwrap()
    }

    /// `Image.fromarray(mask.astype(np.uint8) * 255)`.
    pub fn from_mask(width: usize, height: usize, mask: &[bool]) -> Self {
        Plane { width, height, data: mask.iter().map(|&m| if m { 255 } else { 0 }).collect() }
    }

    pub fn get(&self, x: usize, y: usize) -> u8 {
        self.data[y * self.width + x]
    }
}

/// `image.resize((width, height), filter)` with the default box (the whole image).
pub fn resize(plane: &Plane, width: usize, height: usize, filter: Filter) -> Plane {
    resize_box(plane, width, height, filter, (0.0, 0.0, plane.width as f64, plane.height as f64))
}

/// `image.resize(size, filter, box=(x0, y0, x1, y1))`.
pub fn resize_box(plane: &Plane, width: usize, height: usize, filter: Filter, area: (f64, f64, f64, f64)) -> Plane {
    if width == plane.width && height == plane.height && area == (0.0, 0.0, plane.width as f64, plane.height as f64) {
        return plane.clone();
    }
    if filter == Filter::Nearest {
        return resize_nearest(plane, width, height, area);
    }
    let need_horizontal = width != plane.width || area.0 != 0.0 || area.2 != width as f64;
    let need_vertical = height != plane.height || area.1 != 0.0 || area.3 != height as f64;
    let horizontal = coefficients(plane.width, area.0, area.2, width, filter);
    let vertical = coefficients(plane.height, area.1, area.3, height, filter);
    // Pillow runs the vertical pass first when the height shrinks by more than
    // twice as much as the width.
    let shrink_y = plane.height as i64 - height as i64;
    let horizontal_first = !(shrink_y > 0 && shrink_y > (plane.width as i64 - width as i64) * 2);
    if horizontal_first {
        let mut current = plane.clone();
        let mut vertical = vertical;
        if need_horizontal {
            let first = vertical[0].0;
            let last = vertical[height - 1].0 + vertical[height - 1].1.len();
            for row in &mut vertical {
                row.0 -= first;
            }
            current = horizontal_pass(plane, &horizontal, first, last);
        }
        if need_vertical {
            current = vertical_pass(&current, &vertical);
        }
        current
    } else {
        let mut current = vertical_pass(plane, &vertical);
        if need_horizontal {
            current = horizontal_pass(&current, &horizontal, 0, current.height);
        }
        current
    }
}

fn horizontal_pass(plane: &Plane, horizontal: &[(usize, Vec<i32>)], first: usize, last: usize) -> Plane {
    let width = horizontal.len();
    let mut out = Plane::new(width, last - first);
    for y in 0..out.height {
        let source = &plane.data[(y + first) * plane.width..(y + first + 1) * plane.width];
        for (x, (xmin, k)) in horizontal.iter().enumerate() {
            let mut ss: i64 = 1 << (PRECISION_BITS - 1);
            for (i, &w) in k.iter().enumerate() {
                ss += source[xmin + i] as i64 * w as i64;
            }
            out.data[y * width + x] = clip8(ss);
        }
    }
    out
}

fn vertical_pass(plane: &Plane, vertical: &[(usize, Vec<i32>)]) -> Plane {
    let mut out = Plane::new(plane.width, vertical.len());
    for (y, (ymin, k)) in vertical.iter().enumerate() {
        for x in 0..plane.width {
            let mut ss: i64 = 1 << (PRECISION_BITS - 1);
            for (i, &w) in k.iter().enumerate() {
                ss += plane.data[(ymin + i) * plane.width + x] as i64 * w as i64;
            }
            out.data[y * plane.width + x] = clip8(ss);
        }
    }
    out
}

/// Pillow's NEAREST resize (`ImagingScaleAffine`): source positions accumulate one
/// step per pixel from half a step in; positions outside the source stay 0.
fn resize_nearest(plane: &Plane, width: usize, height: usize, area: (f64, f64, f64, f64)) -> Plane {
    let coord = |v: f64| if v < 0.0 { -1 } else { v as i64 };
    let xstep = (area.2 - area.0) / width as f64;
    let ystep = (area.3 - area.1) / height as f64;
    let mut xin = Vec::with_capacity(width);
    let mut xo = area.0 + xstep * 0.5;
    for _ in 0..width {
        xin.push(coord(xo));
        xo += xstep;
    }
    let mut out = Plane::new(width, height);
    let mut yo = area.1 + ystep * 0.5;
    for y in 0..height {
        let sy = coord(yo);
        yo += ystep;
        if sy < 0 || sy >= plane.height as i64 {
            continue;
        }
        for (x, &sx) in xin.iter().enumerate() {
            if sx >= 0 && sx < plane.width as i64 {
                out.data[y * width + x] = plane.data[sy as usize * plane.width + sx as usize];
            }
        }
    }
    out
}

pub fn split_rgb(image: &RgbImage) -> [Plane; 3] {
    let (width, height) = (image.width() as usize, image.height() as usize);
    let mut planes = [Plane::new(width, height), Plane::new(width, height), Plane::new(width, height)];
    for (i, pixel) in image.pixels().enumerate() {
        for c in 0..3 {
            planes[c].data[i] = pixel[c];
        }
    }
    planes
}

pub fn merge_rgb(planes: &[Plane; 3]) -> RgbImage {
    let (width, height) = (planes[0].width, planes[0].height);
    let mut raw = Vec::with_capacity(width * height * 3);
    for i in 0..width * height {
        for plane in planes {
            raw.push(plane.data[i]);
        }
    }
    RgbImage::from_raw(width as u32, height as u32, raw).unwrap()
}

pub fn resize_rgb(image: &RgbImage, width: usize, height: usize, filter: Filter) -> RgbImage {
    let planes = split_rgb(image).map(|plane| resize(&plane, width, height, filter));
    merge_rgb(&planes)
}

/// `image.convert("L")`: ITU-R 601-2 luma in Pillow's fixed point.
pub fn luma(r: u8, g: u8, b: u8) -> u8 {
    ((r as u32 * 19595 + g as u32 * 38470 + b as u32 * 7471 + 0x8000) >> 16) as u8
}

pub fn convert_l(image: &RgbImage) -> Plane {
    Plane {
        width: image.width() as usize,
        height: image.height() as usize,
        data: image.pixels().map(|p| luma(p[0], p[1], p[2])).collect(),
    }
}

/// `ImageFilter.BoxBlur(radius)`: a horizontal then a vertical pass, edge pixels
/// extended, the pixels just outside the window weighted by the fractional radius.
pub fn box_blur(plane: &Plane, radius: f64) -> Plane {
    if radius == 0.0 {
        return plane.clone();
    }
    let horizontal = blur_rows(plane, radius);
    let transposed = transpose(&horizontal);
    transpose(&blur_rows(&transposed, radius))
}

fn transpose(plane: &Plane) -> Plane {
    let mut out = Plane::new(plane.height, plane.width);
    for y in 0..plane.height {
        for x in 0..plane.width {
            out.data[x * plane.height + y] = plane.data[y * plane.width + x];
        }
    }
    out
}

fn blur_rows(plane: &Plane, float_radius: f64) -> Plane {
    let radius = float_radius as i64;
    let ww = ((1u64 << 24) as f64 / (float_radius * 2.0 + 1.0)) as u64;
    let fw = ((1u64 << 24) - (radius as u64 * 2 + 1) * ww) / 2;
    let last = plane.width as i64 - 1;
    let mut out = Plane::new(plane.width, plane.height);
    if plane.width == 0 {
        return out;
    }
    // A running window sum: summing the window afresh per pixel took 1.8 s of a 4K frame's
    // rock proposals (radius 36, live 2026-12-24), and every scan pass was refused as stale.
    for y in 0..plane.height {
        let row = &plane.data[y * plane.width..(y + 1) * plane.width];
        let at = |i: i64| row[i.clamp(0, last) as usize] as u64;
        let mut acc: u64 = (-radius..=radius).map(at).sum();
        for x in 0..plane.width as i64 {
            if x > 0 {
                acc = acc + at(x + radius) - at(x - radius - 1);
            }
            let bulk = acc * ww + (at(x - radius - 1) + at(x + radius + 1)) * fw;
            out.data[y * plane.width + x as usize] = ((bulk + (1 << 23)) >> 24) as u8;
        }
    }
    out
}

/// `ImageFilter.RankFilter(size, rank)` with edges extended: Median/Min/MaxFilter.
pub fn rank_filter(plane: &Plane, size: usize, rank: usize) -> Plane {
    let margin = (size / 2) as i64;
    let mut out = Plane::new(plane.width, plane.height);
    let mut window = Vec::with_capacity(size * size);
    for y in 0..plane.height as i64 {
        for x in 0..plane.width as i64 {
            window.clear();
            for dy in -margin..size as i64 - margin {
                let sy = (y + dy).clamp(0, plane.height as i64 - 1) as usize;
                for dx in -margin..size as i64 - margin {
                    let sx = (x + dx).clamp(0, plane.width as i64 - 1) as usize;
                    window.push(plane.data[sy * plane.width + sx]);
                }
            }
            window.sort_unstable();
            out.data[y as usize * plane.width + x as usize] = window[rank];
        }
    }
    out
}

pub fn median_filter(plane: &Plane, size: usize) -> Plane {
    rank_filter(plane, size, size * size / 2)
}

pub fn min_filter(plane: &Plane, size: usize) -> Plane {
    rank_filter(plane, size, 0)
}

pub fn max_filter(plane: &Plane, size: usize) -> Plane {
    rank_filter(plane, size, size * size - 1)
}

/// `image.crop((x0, y0, x1, y1))`: pixels outside the image are black; a reversed box is empty.
pub fn crop(image: &RgbImage, x0: i64, y0: i64, x1: i64, y1: i64) -> RgbImage {
    let (w, h) = ((x1 - x0).max(0) as u32, (y1 - y0).max(0) as u32);
    let mut out = RgbImage::new(w, h);
    let (iw, ih) = (image.width() as i64, image.height() as i64);
    for y in 0..h as i64 {
        let sy = y0 + y;
        if sy < 0 || sy >= ih {
            continue;
        }
        for x in 0..w as i64 {
            let sx = x0 + x;
            if sx >= 0 && sx < iw {
                out.put_pixel(x as u32, y as u32, *image.get_pixel(sx as u32, sy as u32));
            }
        }
    }
    out
}

/// `canvas.paste(part, (x, y))`: parts outside the canvas are clipped.
pub fn paste(canvas: &mut RgbImage, part: &RgbImage, x: i64, y: i64) {
    for py in 0..part.height() as i64 {
        let ty = y + py;
        if ty < 0 || ty >= canvas.height() as i64 {
            continue;
        }
        for px in 0..part.width() as i64 {
            let tx = x + px;
            if tx >= 0 && tx < canvas.width() as i64 {
                canvas.put_pixel(tx as u32, ty as u32, *part.get_pixel(px as u32, py as u32));
            }
        }
    }
}

/// `image.convert("HSV")` for one pixel: Pillow's `rgb2hsv_row`, with its float/double mix.
pub fn hsv(r: u8, g: u8, b: u8) -> [u8; 3] {
    let maxc = r.max(g).max(b);
    let minc = r.min(g).min(b);
    if minc == maxc {
        return [0, 0, maxc];
    }
    let cr = (maxc - minc) as f32;
    let s = cr / maxc as f32;
    let rc = (maxc - r) as f32 / cr;
    let gc = (maxc - g) as f32 / cr;
    let bc = (maxc - b) as f32 / cr;
    let h: f32 = if r == maxc {
        bc - gc
    } else if g == maxc {
        (2.0 + rc as f64 - bc as f64) as f32
    } else {
        (4.0 + gc as f64 - rc as f64) as f32
    };
    let h = ((h as f64 / 6.0 + 1.0) % 1.0) as f32;
    let clip = |v: f64| (v as i32).clamp(0, 255) as u8;
    [clip(h as f64 * 255.0), clip(s as f64 * 255.0), maxc]
}

/// An RGB image as `convert("L")` then `resize(size)` with Pillow's default (BICUBIC).
pub fn gray_resized(image: &RgbImage, width: usize, height: usize) -> Plane {
    resize(&convert_l(image), width, height, Filter::Bicubic)
}

/// `Image.fromarray(mask.astype(np.uint8) * 255)` for a mask.
pub fn plane_from_mask(mask: &crate::np::Mask) -> Plane {
    Plane::from_mask(mask.width, mask.height, &mask.data)
}
