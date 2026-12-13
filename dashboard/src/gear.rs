//! Docked gear changes in the Item Shop: open it, the hold's weapons, install and uninstall by drag
//! (`gear.py`).
//!
//! Mapped live 2026-11-29 at the Gemino outpost (2560 x 1440, HUD factor 0.865) with a Level 1
//! 'Blitzer' Heavy Cannon Battery from the hold, round trip, nothing spent:
//! - Docked -> ITEM SHOP (bottom bar; not Ship Customization, which is paint, decals and the name).
//! - Tabs STORE (buying: REQUISITION), HOLD, LOCKER. A column of category icons on the left;
//!   Weapons is the gun. The ship's slot diagram on the right (P, W, C, H, E, R hexes).
//! - Install: drag the item's icon from the hold row onto a slot -> "INSTALL ITEM" with
//!   INSTALL / CANCEL. Uninstall: drag the slot's icon onto the hold list -> "UNINSTALL ITEM" with
//!   UNINSTALL / CANCEL. The confirm button sits at the same place in both.
//! - Right-click on a hold item opens its detail window (stats, upgrades), nothing else.
//!
//! Never clicked, and given no place here: SELL (on every hold row), SELL ALL JUNK ITEMS,
//! REQUISITION, UPGRADE (they spend or sell; the user, 2026-11-29: "be careful to not sell
//! equipment"). A confirm button is clicked only while its dialog is recognised.
//!
//! Places are HUD units (station.point): CENTRE from the screen centre, BOTTOM from its bottom centre.
//!
//! Deviation: Python's dict constants are ordered slices of pairs; `parse_ops` treats a slot or
//! type that is not a string as unknown (Python raised TypeError for a list or dict there).

use crate::exception::Exception;
use serde_json::Value;

pub type Point = (i64, i64);

/// The Weapons category's submenu (it opens while the mouse rests on the icon), CENTRE.
pub const TYPES: &[(&str, Point)] = &[("Cannons", (-732, -102)), ("Missile launchers", (-732, -59)),
    ("Torpedo launchers", (-732, -16)), ("Flak", (-732, 27)), ("Point defense", (-732, 69)),
    ("Deployable", (-732, 112)), ("Mining", (-732, 154))];

/// Each ship's weapon slots on the diagram (CENTRE). Named by place on the diagram, not by the
/// flight HUD's slot keys: W1 the left view's nose, W2/W3 its upper pair, W4/W5 its lower pair,
/// W6 the right view's nose, W7/W8 its pair (the Jormung; each ship's diagram differs).
pub const SLOTS: &[(&str, &[(&str, Point)])] = &[
    ("Jormung", &[("W1", (188, -430)), ("W2", (73, -138)), ("W3", (313, -138)), ("W4", (66, 34)),
                  ("W5", (320, 34)), ("W6", (755, -425)), ("W7", (608, -125)), ("W8", (897, -125))]),
    // The Hel (8 weapon slots; live 2026-11-29 mining lasers in W1-W5 and W8): the left view's
    // nose, three pairs down it, and the right view's nose.
    ("Hel", &[("W1", (188, -457)), ("W2", (96, -312)), ("W3", (283, -312)), ("W4", (96, -194)),
              ("W5", (283, -194)), ("W6", (96, -74)), ("W7", (283, -74)), ("W8", (760, -422))]),
    // The Nidhogg (8 weapon slots, all fitted live 2026-11-29): the left view's two columns of
    // three (launchers W1-W3, guns W4-W6) and the right view's pair (guns W7, W8).
    ("Nidhogg", &[("W1", (64, -6)), ("W2", (6, 127)), ("W3", (69, 254)), ("W4", (335, -6)),
                  ("W5", (364, 127)), ("W6", (330, 254)), ("W7", (682, -162)), ("W8", (821, -162))]),
];

/// `SLOTS[ship]`.
pub fn slots(ship: &str) -> Option<&'static [(&'static str, Point)]> {
    SLOTS.iter().find(|(name, _)| *name == ship).map(|(_, slots)| *slots)
}

fn has_slot(ship: &str, slot: Option<&Value>) -> bool {
    let slot = slot.and_then(Value::as_str);
    slots(ship).is_some_and(|known| known.iter().any(|(name, _)| Some(*name) == slot))
}

/// Python `value in (None, True)`: `1` and `1.0` equal True.
fn none_or_true(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(true)) => true,
        Some(Value::Number(n)) => n.as_f64() == Some(1.0),
        _ => false,
    }
}

/// `ops` as given, or ValueError: [{"install": {"row": 0, "slot": "W2"}}, {"uninstall": {"slot": "W2"}}].
pub fn parse_ops(ship_name: &Value, ops: &Value) -> Result<Value, Exception> {
    let Some(ship) = ship_name.as_str().filter(|ship| slots(ship).is_some()) else {
        return Err(Exception::value("ship: no slot diagram measured"));
    };
    let Some(list) = ops.as_array().filter(|ops| !ops.is_empty() && ops.len() <= 16) else {
        return Err(Exception::value("ops"));
    };
    for (index, op) in list.iter().enumerate() {
        let kinds: Vec<&str> = ["install", "uninstall", "clear", "fill", "forget"].into_iter()
            .filter(|kind| op.as_object().is_some_and(|o| o.contains_key(*kind))).collect();
        if kinds.len() != 1 || !op[kinds[0]].is_object() {
            return Err(Exception::value(format!("op {index}: install, uninstall, clear, fill or forget")));
        }
        let (kind, detail) = (kinds[0], &op[kinds[0]]);
        if kind == "forget" {
            continue;
        }
        if kind == "clear" || kind == "fill" {
            let chosen = detail.get("slots").and_then(Value::as_array);
            if !chosen.is_some_and(|s| !s.is_empty() && s.iter().all(|slot| has_slot(ship, Some(slot)))) {
                return Err(Exception::value(format!("op {index}: slots")));
            }
            let kind_known = detail.get("type").and_then(Value::as_str).is_some_and(|t| TYPES.iter().any(|(n, _)| *n == t));
            if kind == "fill" && !kind_known {
                return Err(Exception::value(format!("op {index}: type")));
            }
            let carry = detail.get("carry");
            let carry_ok = matches!(carry, None | Some(Value::Null)) || carry.and_then(Value::as_str).is_some_and(|c| c == "new" || c == "add");
            if !carry_ok || !none_or_true(detail.get("carried")) {
                return Err(Exception::value(format!("op {index}: carry new|add, carried true")));
            }
            continue;
        }
        if !has_slot(ship, detail.get("slot")) {
            return Err(Exception::value(format!("op {index}: slot")));
        }
        let row = detail.get("row").filter(|r| r.is_i64() || r.is_u64()).and_then(Value::as_i64);
        if kind == "install" && !row.is_some_and(|r| (0..5).contains(&r)) {
            return Err(Exception::value(format!("op {index}: row 0-4")));
        }
    }
    Ok(ops.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// test_gear.test_ops_are_checked_before_anything_is_clicked
    #[test]
    fn ops_are_checked_before_anything_is_clicked() {
        let ok = json!([{"fill": {"type": "Mining", "slots": ["W1", "W2"]}}, {"clear": {"slots": ["W3"]}},
                        {"install": {"row": 0, "slot": "W2"}}, {"uninstall": {"slot": "W2"}}]);
        assert_eq!(parse_ops(&json!("Jormung"), &ok).unwrap(), ok);
        let five: Vec<Value> = (0..5).flat_map(|_| ok.as_array().unwrap().clone()).collect();
        for (ship, ops) in [("Surtur", ok.clone()), ("Jormung", json!([])), ("Jormung", json!([{"sell": {"row": 0}}])),
                            ("Jormung", json!([{"fill": {"type": "Lasers", "slots": ["W1"]}}])),
                            ("Jormung", json!([{"clear": {"slots": ["W9"]}}])), ("Jormung", json!([{"install": {"row": 5, "slot": "W1"}}])),
                            ("Jormung", json!([{"install": {"row": -1, "slot": "W1"}}])), ("Jormung", Value::Array(five))] {
            let error = parse_ops(&json!(ship), &ops).unwrap_err();
            assert_eq!(error.kind, "ValueError", "{ship} {ops}");
        }
        assert!(parse_ops(&json!("Hel"), &json!([{"forget": {}}, {"clear": {"slots": ["W8"], "carry": "add", "carried": true}}])).is_ok());
        assert!(parse_ops(&json!("Hel"), &json!([{"clear": {"slots": ["W8"], "carry": "keep"}}])).is_err());
    }
}
