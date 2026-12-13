//! Rock proposals on real captures: what the scan run clicks and steers toward.

use bsgo::fixtures;
use bsgo::visible_scan_vision::{dense_heading, visible_rock_candidates};

#[test]
fn rocks_before_a_red_nebula_are_proposed_and_steered_toward() {
    // Live 2026-12-13 in Spectris, after the sky was redone in red: the saturated sky around
    // every rock read as label ink and ship-marker text, a plainly visible cluster gave no
    // proposals and the scan run ended with nowhere to move.
    let frame = fixtures::image("tools/offline-bot/tests/fixtures/visible_scan/dec13-2560-red-nebula-cluster.png");
    let inside: Vec<_> = visible_rock_candidates(&frame).into_iter()
        .filter(|row| (1500..=1800).contains(&row.x) && (500..=740).contains(&row.y)).collect();
    assert!(inside.len() >= 10, "{} rocks proposed in the cluster", inside.len());
    let heading = dense_heading(&frame, 350.0, 3, None, true).expect("a heading into the cluster");
    assert!(heading["rocks"].as_u64().unwrap() >= 7, "{heading}");
}
