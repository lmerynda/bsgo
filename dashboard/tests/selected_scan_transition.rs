//! verify_selected_scan_transition on the reviewed native marker pairs (test_selected_scan_vision):
//! a reviewed baseline plus continuity proves a scan; any broken link leaves it unknown.

use bsgo::scan_catalog::CandidateObservation;
use bsgo::selected_scan_vision::verify_selected_scan_transition;
use bsgo::state::ObservationContext;
use bsgo::tracking::SelectionTrack;
use image::RgbImage;

fn image(number: u32, state: &str) -> RgbImage {
    bsgo::fixtures::image(&format!("tools/offline-bot/tests/fixtures/selected_scan_markers/scan{number}-{state}.png"))
}

struct Pair {
    before_image: RgbImage,
    after_image: RgbImage,
    before: CandidateObservation,
    after: CandidateObservation,
    before_track: SelectionTrack,
    after_track: SelectionTrack,
}

fn pair(number: u32) -> Pair {
    let (before_image, after_image) = (image(number, "unscanned"), image(number, "scanned"));
    let context = ObservationContext::new(1, "native-marker-fixture", before_image.dimensions(), "42:17", 1).unwrap();
    let mut before = CandidateObservation::new(context.clone(), 0, 1, 10.0, "native-before.png",
        [0, 0, before_image.width() as i64, before_image.height() as i64], "reviewed-rock-outline");
    before.distance = Some(1904.0);
    before.scan_state = "unscanned".into();
    before.selected = true;
    let mut after = before.clone();
    after.acquisition_sequence = 21;
    after.acquired_at = 18.0;
    after.image_reference = "native-after.png".into();
    after.scan_state = "unknown".into();
    let before_track = SelectionTrack { track_id: 1, context, established_at: 9.0, last_evidence_at: 10.0,
        signature: "asteroid:hp:3344".into(), portrait: vec![0; 144], selection_revision: Some(1),
        continuity: "confirmed".into(), reason: "continuous_evidence".into() };
    let after_track = SelectionTrack { last_evidence_at: 18.0, ..before_track.clone() };
    Pair { before_image, after_image, before, after, before_track, after_track }
}

fn verify(p: &Pair) -> (String, String) {
    let result = verify_selected_scan_transition(&p.before_image, &p.after_image, &p.before, &p.after, &p.before_track, &p.after_track);
    (result.scan_state.to_string(), result.reason)
}

#[test]
fn native_transition_requires_reviewed_baseline_and_continuity() {
    for number in [36, 37, 38] {
        let p = pair(number);
        let result = verify_selected_scan_transition(&p.before_image, &p.after_image, &p.before, &p.after, &p.before_track, &p.after_track);
        assert_eq!((result.scan_state, result.reason.as_str()), ("scanned", "selected_scan_texture_transition_verified"), "{number}");
        assert_eq!(result.resource, None);
        assert_eq!((result.before_image_reference.as_str(), result.after_image_reference.as_str()), ("native-before.png", "native-after.png"));
    }
}

#[test]
fn context_camera_reselection_gap_and_bad_range_block_transition() {
    let changes: Vec<(&str, Box<dyn Fn(&mut Pair)>)> = vec![
        ("view revision", Box::new(|p| p.after.view_revision = 1)),
        ("deselected", Box::new(|p| p.after.selected = false)),
        ("other rock", Box::new(|p| p.after.visual_signature = "other-rock".into())),
        ("range", Box::new(|p| p.after.distance = Some(2000.0))),
        ("not newer", Box::new(|p| p.after.acquisition_sequence = 1)),
        ("same image", Box::new(|p| p.after.image_reference = "native-before.png".into())),
        ("unreviewed baseline", Box::new(|p| p.before.scan_state = "unknown".into())),
        ("other track", Box::new(|p| p.after_track.track_id = 2)),
        ("uncertain", Box::new(|p| p.after_track.continuity = "uncertain".into())),
        ("re-established", Box::new(|p| p.after_track.established_at = 17.0)),
    ];
    for (name, change) in changes {
        let mut p = pair(37);
        change(&mut p);
        assert_eq!(verify(&p).0, "unknown", "{name}");
    }
}

#[test]
fn already_scanned_baseline_and_unseen_effect_do_not_prove_new_scan() {
    let mut p = pair(37);
    p.before_image = p.after_image.clone();
    assert_eq!(verify(&p).1, "baseline_already_has_scan_texture");
    let mut p = pair(37);
    p.after_image = p.before_image.clone();
    assert_eq!(verify(&p).0, "unknown");
}

#[test]
fn wrong_image_geometry_stays_unknown() {
    let mut p = pair(37);
    p.before_image = RgbImage::new(10, 10);
    assert_eq!(verify(&p).1, "image_context_geometry_mismatch");
}
