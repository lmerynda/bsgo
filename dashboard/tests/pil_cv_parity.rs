//! Pillow, cv2 and numpy results (dashboard/parity/pil_cv.py) reproduced exactly.

use bsgo::cv;
use bsgo::fixtures::golden;
use bsgo::pil::{self, Filter, Plane};
use serde_json::Value;

fn bytes(v: &Value) -> Vec<u8> {
    v.as_array().unwrap().iter().map(|x| x.as_u64().unwrap() as u8).collect()
}

fn floats(v: &Value) -> Vec<f64> {
    v.as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect()
}

fn dims(case: &Value) -> (usize, usize) {
    (case["w"].as_u64().unwrap() as usize, case["h"].as_u64().unwrap() as usize)
}

#[test]
fn resize_matches_pillow() {
    let cases = golden("pil_cv.json");
    for case in cases["resize"].as_array().unwrap() {
        let (w, h) = dims(case);
        let src = Plane { width: w, height: h, data: bytes(&case["src"]) };
        let filter = match case["filter"].as_str().unwrap() {
            "nearest" => Filter::Nearest, "box" => Filter::Box, "bilinear" => Filter::Bilinear, _ => Filter::Bicubic,
        };
        let size = &case["size"];
        let (ow, oh) = (size[0].as_u64().unwrap() as usize, size[1].as_u64().unwrap() as usize);
        let out = pil::resize(&src, ow, oh, filter);
        assert_eq!(out.data, bytes(&case["out"]), "{w}x{h} -> {ow}x{oh} {filter:?}");
    }
}

#[test]
fn filters_match_pillow() {
    let cases = golden("pil_cv.json");
    for case in cases["filters"].as_array().unwrap() {
        let (w, h) = dims(case);
        let src = Plane { width: w, height: h, data: bytes(&case["src"]) };
        let name = case["filter"].as_str().unwrap();
        let out = match name {
            "box1" => pil::box_blur(&src, 1.0),
            "box2" => pil::box_blur(&src, 2.0),
            "box5" => pil::box_blur(&src, 5.0),
            "median3" => pil::median_filter(&src, 3),
            "median7" => pil::median_filter(&src, 7),
            "min3" => pil::min_filter(&src, 3),
            "max3" => pil::max_filter(&src, 3),
            other => panic!("{other}"),
        };
        assert_eq!(out.data, bytes(&case["out"]), "{w}x{h} {name}");
    }
}

#[test]
fn luma_matches_pillow() {
    let cases = golden("pil_cv.json");
    for case in cases["luma"].as_array().unwrap() {
        let (w, h) = dims(case);
        let rgb = image::RgbImage::from_raw(w as u32, h as u32, bytes(&case["src"])).unwrap();
        assert_eq!(pil::convert_l(&rgb).data, bytes(&case["out"]));
    }
}

#[test]
fn components_match_cv2() {
    let cases = golden("pil_cv.json");
    for case in cases["components"].as_array().unwrap() {
        let (w, h) = dims(case);
        let mask: Vec<bool> = bytes(&case["mask"]).iter().map(|&b| b != 0).collect();
        let connectivity = case["connectivity"].as_u64().unwrap() as u8;
        let got = cv::connected_components(&mask, w, h, connectivity);
        assert_eq!(got.count as u64, case["count"].as_u64().unwrap(), "{w}x{h} c{connectivity}");
        let labels: Vec<u32> = case["labels"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
        assert_eq!(got.labels, labels, "{w}x{h} c{connectivity} labels");
        let plain: Vec<u32> = case["plain_labels"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
        assert_eq!(got.labels, plain, "{w}x{h} c{connectivity} connectedComponents labels");
        for (label, stat) in case["stats"].as_array().unwrap().iter().enumerate().skip(1) {
            let s = got.stats[label];
            let want: Vec<usize> = stat.as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as usize).collect();
            assert_eq!(vec![s.left, s.top, s.width, s.height, s.area], want, "label {label}");
        }
    }
}

#[test]
fn dilate_matches_cv2() {
    let cases = golden("pil_cv.json");
    for case in cases["dilate"].as_array().unwrap() {
        let (w, h) = dims(case);
        let mask: Vec<bool> = bytes(&case["mask"]).iter().map(|&b| b != 0).collect();
        let (kw, kh) = (case["kw"].as_u64().unwrap() as usize, case["kh"].as_u64().unwrap() as usize);
        let out: Vec<u8> = cv::dilate(&mask, w, h, kw, kh).iter().map(|&b| b as u8).collect();
        assert_eq!(out, bytes(&case["out"]), "{w}x{h} kernel {kw}x{kh}");
    }
}

#[test]
fn match_template_matches_cv2() {
    let cases = golden("pil_cv.json");
    for case in cases["match"].as_array().unwrap() {
        let (w, h) = dims(case);
        let (tw, th) = (case["tw"].as_u64().unwrap() as usize, case["th"].as_u64().unwrap() as usize);
        let image: Vec<f32> = floats(&case["image"]).iter().map(|&v| v as f32).collect();
        let template: Vec<f32> = floats(&case["template"]).iter().map(|&v| v as f32).collect();
        let got = cv::match_template_ccoeff_normed(&image, w, h, &template, tw, th, 3);
        for (a, b) in got.iter().zip(floats(&case["out"])) {
            assert!((a - b).abs() < 1e-4, "{a} vs {b}");
        }
        let max = got.iter().cloned().fold(f64::MIN, f64::max);
        assert!((max - case["max"].as_f64().unwrap()).abs() < 1e-4);
    }
}

#[test]
fn median_and_percentile_match_numpy() {
    let cases = golden("pil_cv.json");
    for case in cases["stats"].as_array().unwrap() {
        let values = floats(&case["values"]);
        assert_eq!(cv::median(&values), case["median"].as_f64().unwrap());
        for (q, want) in case["percentiles"].as_object().unwrap() {
            let got = cv::percentile(&values, q.parse().unwrap());
            assert!((got - want.as_f64().unwrap()).abs() <= 1e-12 * want.as_f64().unwrap().abs().max(1.0), "q{q}: {got} vs {want}");
        }
    }
}
