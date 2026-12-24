//! Weapon slots, plate counts and the ammo panel readers on fixture frames: the Python
//! results (dashboard/parity/ammo_slots.py) reproduced exactly, and the slot cases of
//! tools/offline-bot/tests/test_spectris_vision.py (SlotTests).

use bsgo::ammo_plates::read_ammo;
use bsgo::ammo_restock::{buy_ready, panel_open};
use bsgo::fixtures::{self, golden};
use bsgo::weapon_slots::{SIDES, SideState, slot_states, side_states};
use serde_json::Value;

#[test]
fn readers_match_python_on_every_fixture_frame() {
    let cases = golden("ammo_slots.json");
    for case in cases["cases"].as_array().unwrap() {
        let image = fixtures::image(case["frame"].as_str().unwrap());
        let scale = case["scale"].as_f64().unwrap();
        let label = format!("{} at {scale}", case["frame"]);
        let states = slot_states(&image, scale);
        for (slot, state) in &states {
            let want = &case["slots"][slot.to_string()];
            assert_eq!((state.active, state.in_arc, state.reach),
                       (want["active"].as_bool().unwrap(), want["in_arc"].as_bool().unwrap(), want["reach"].as_bool().unwrap()),
                       "{label} slot {slot}");
        }
        let ammo: Vec<Value> = (1..=8).map(|slot| read_ammo(&image, scale, slot).map_or(Value::Null, Value::from)).collect();
        assert_eq!(&Value::Array(ammo), &case["ammo"], "{label}");
        assert_eq!(panel_open(&image, scale, 3), case["panel_open"].as_bool().unwrap(), "{label}");
        assert_eq!(buy_ready(&image, scale, 3), case["buy_ready"].as_bool().unwrap(), "{label}");
    }
}

fn lit(name: &str) -> (Vec<u8>, Vec<u8>, Vec<(String, SideState)>) {
    let image = fixtures::image(&format!("tools/offline-bot/tests/fixtures/hud_scale/{name}"));
    let states = slot_states(&image, 1.1357);
    let in_arc = states.iter().filter(|(_, s)| s.in_arc).map(|(k, _)| *k).collect();
    let active = states.iter().filter(|(_, s)| s.active).map(|(k, _)| *k).collect();
    (in_arc, active, side_states(&states, &SIDES))
}

#[test]
fn a_target_on_the_right_lights_slots_6_to_8() {
    let (in_arc, active, sides) = lit("oct29-windowed-platform-selected.png");
    assert_eq!((in_arc, active), (vec![6, 7, 8], vec![]));
    assert_eq!(sides, vec![("left".to_string(), SideState { active: false, in_arc: false }),
                           ("right".to_string(), SideState { active: false, in_arc: true })]);
}

#[test]
fn a_toggled_slot_shows_its_white_outline() {
    let (in_arc, active, sides) = lit("oct29-windowed-platform-slot6-on.png");
    assert_eq!((in_arc, active), (vec![6, 7, 8], vec![6]));
    assert!(sides[1].1.active);
}

#[test]
fn without_a_target_no_slot_is_lit() {
    let (in_arc, active, _) = lit("oct29-windowed-no-target.png");
    assert_eq!((in_arc, active), (vec![], vec![]));
}
