//! Game dialogs on real captures: which one is up, and where its harmless answer is.

use bsgo::dialogs::{Dialog, dialog};
use image::RgbImage;

/// The live 4K frame's HUD factor (Gemino, 2026-12-25).
const HUD: f64 = 1.5124;

fn frame_with(name: &str, x: i64, y: i64) -> RgbImage {
    let part = bsgo::fixtures::image(&format!("dashboard/assets/data/{name}"));
    let mut frame = RgbImage::new(3840, 2160);
    bsgo::pil::paste(&mut frame, &part, x, y);
    frame
}

#[test]
fn the_call_mining_ship_dialog_is_seen_with_its_cancel_as_the_answer() {
    // Live 2026-12-25: a blind Z on a scanned rock opened it, with a line of text (COST: 100.0) in
    // the body that the old flat-body rule refused; the scan pass clicked on under it for a minute.
    let frame = frame_with("dialog-call-mining-ship-3840-at-1360-820.png", 1360, 820);
    let Dialog::TwoButton { no } = dialog(Some(&frame), Some(HUD)) else { panic!("{:?}", dialog(Some(&frame), Some(HUD))) };
    // Cancel spans x 1870-2150, y 1255-1335 on the frame; Order starts at x 2180.
    assert!((1880..2140).contains(&no.0) && (1260..1330).contains(&no.1), "{no:?}");
}

#[test]
fn no_dialog_on_an_empty_frame_or_none() {
    assert_eq!(dialog(Some(&RgbImage::new(3840, 2160)), Some(HUD)), Dialog::Closed);
    assert_eq!(dialog(Some(&RgbImage::new(0, 0)), Some(HUD)), Dialog::Closed);
    assert_eq!(dialog(None, Some(HUD)), Dialog::Closed);
}
