//! Pure approach decisions from fresh observations; never emits input itself (`policy.py`).
//!
//! The target identity is the calibrated HUD signature, not a unique game object ID. The
//! independent portrait signature supplements it but does not prove identity.

use crate::state::Snapshot;
use crate::tracking::portrait_difference;
use serde_json::Value;

/// The observed evidence does not authorize continuing this approach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyError(pub String);

impl std::fmt::Display for PolicyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PolicyError {}

fn fail<T>(message: impl Into<String>) -> Result<T, PolicyError> {
    Err(PolicyError(message.into()))
}

/// A finite JSON number (not a bool).
fn number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|v| v.is_finite())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Observation {
    pub distance: f64,
    pub speed: f64,
    pub acquired_at: f64,
    pub acquisition_sequence: u64,
    pub target_identity: String,
    pub target_portrait: Vec<i64>,
    pub speed_observed_at: f64,
}

type Context = (u64, String, (u32, u32));

/// The prototype's guarded approach/braking policy. Time parameters are seconds on the
/// snapshot clock. A command to idle throttle does not establish a stop: a later fresh speed
/// observation of zero is required. Call at about a two-second decision cadence.
#[derive(Debug, Clone)]
pub struct ApproachPolicy {
    pub brake_at: f64,
    pub launch_clearance: f64,
    pub max_speed: f64,
    pub max_frame_age: f64,
    pub brake_ack: f64,
    pub max_braking: f64,
    pub max_observation_gap: f64,
    pub phase: &'static str,
    pub identity: Option<String>,
    pub portrait: Option<Vec<i64>>,
    pub context: Option<Context>,
    pub last: Option<Observation>,
    pub brake: Option<Observation>,
    pub final_observation: Option<Observation>,
    pub brake_samples: u32,
    pub brake_acknowledged: bool,
    pub brake_progress_at: f64,
    pub minimum_brake_speed: f64,
}

impl ApproachPolicy {
    /// Python's defaults: brake at 900 m, launch clearance 250 m, 44 m/s, 2 s frames, 4 s
    /// brake acknowledgement, 30 s braking, 4 s observation gap.
    pub fn default_bounds() -> Result<Self, PolicyError> {
        Self::new(900.0, 250.0, 44.0, 2.0, 4.0, 30.0, 4.0)
    }

    pub fn new(brake_at: f64, launch_clearance: f64, max_speed: f64, max_frame_age: f64, brake_ack: f64,
               max_braking: f64, max_observation_gap: f64) -> Result<Self, PolicyError> {
        if !brake_at.is_finite() || !(600.0..=1400.0).contains(&brake_at) {
            return fail("Brake threshold must be 600..1400 m");
        }
        if !launch_clearance.is_finite() || !(75.0..=250.0).contains(&launch_clearance) {
            return fail("Launch clearance must be 75..250 m");
        }
        if [max_speed, max_frame_age, brake_ack, max_braking, max_observation_gap].iter().any(|v| !v.is_finite() || *v <= 0.0) {
            return fail("Speed and timing bounds must be positive finite numbers");
        }
        Ok(ApproachPolicy {
            brake_at, launch_clearance, max_speed, max_frame_age, brake_ack, max_braking, max_observation_gap,
            phase: "initial", identity: None, portrait: None, context: None, last: None, brake: None, final_observation: None,
            brake_samples: 0, brake_acknowledged: false, brake_progress_at: 0.0, minimum_brake_speed: 0.0,
        })
    }

    fn observation(&self, snapshot: &Snapshot, now: f64) -> Result<Observation, PolicyError> {
        if !now.is_finite() || !snapshot.acquired_at.is_finite() {
            return fail("Invalid monotonic observation timestamp");
        }
        if !snapshot.healthy {
            return fail(format!("Unhealthy recognition: {}", snapshot.reason.as_deref().unwrap_or("None")));
        }
        if !snapshot.published_at.is_finite() || !(snapshot.acquired_at <= snapshot.published_at && snapshot.published_at <= now) {
            return fail("Invalid snapshot publication timestamp");
        }
        let age = now - snapshot.acquired_at;
        if age < 0.0 || age > self.max_frame_age {
            return fail("Stale HUD observation");
        }
        let context = (snapshot.session_epoch, snapshot.layout.clone(), snapshot.frame_size);
        if self.context.as_ref().is_some_and(|c| *c != context) {
            return fail("Session, layout, or frame size changed");
        }
        let mut values = Vec::new();
        for name in ["distance", "speed", "asteroid_selected", "target_identity", "target_portrait"] {
            let Some(field) = snapshot.fields.get(name).filter(|f| f.valid && !f.value.is_null()) else {
                return fail(format!("Missing or invalid {name}"));
            };
            if !field.observed_at.is_finite() || field.observed_at > snapshot.acquired_at
                || !(0.0 <= now - field.observed_at && now - field.observed_at <= self.max_frame_age) {
                return fail(format!("Stale or invalid {name} observation"));
            }
            values.push(&field.value);
        }
        let (distance, speed) = (number(values[0]), number(values[1]));
        let Some(distance) = distance.filter(|d| *values[2] == Value::Bool(true) && *d >= 0.0) else {
            return fail("Invalid HUD observation");
        };
        let Some(speed) = speed.filter(|s| 0.0 <= *s && *s <= self.max_speed + 0.1) else {
            return fail("Invalid speed");
        };
        let Some(identity) = values[3].as_str().filter(|s| !s.trim().is_empty()) else {
            return fail("Missing visible target identity");
        };
        let Some(portrait) = crate::tracking::portrait(values[4]) else {
            return fail("Missing visible target portrait");
        };
        if self.identity.as_deref().is_some_and(|i| i != identity) {
            return fail("Selected target changed");
        }
        if let Some(previous) = &self.portrait
            && portrait_difference(previous, &portrait) > 0.75 {
            return fail("Selected target portrait changed");
        }
        Ok(Observation { distance, speed, acquired_at: snapshot.acquired_at, acquisition_sequence: snapshot.acquisition_sequence,
                         target_identity: identity.to_string(), target_portrait: portrait,
                         speed_observed_at: snapshot.fields["speed"].observed_at })
    }

    /// Check fresh context/selection at recognition cadence without advancing policy.
    pub fn validate(&self, snapshot: &Snapshot, now: f64) -> Result<Observation, PolicyError> {
        self.observation(snapshot, now)
    }

    /// "accelerate", "brake", "continue" or "complete"; an error ends the approach.
    pub fn decide(&mut self, snapshot: &Snapshot, now: f64) -> Result<&'static str, PolicyError> {
        let row = self.validate(snapshot, now)?;
        if self.phase == "initial" {
            if row.speed != 0.0 {
                return fail("Approach must start stopped");
            }
            if row.distance < self.brake_at + self.launch_clearance {
                return fail("Initial target too close for full-speed approach");
            }
            self.identity = Some(row.target_identity.clone());
            self.portrait = Some(row.target_portrait.clone());
            self.context = Some((snapshot.session_epoch, snapshot.layout.clone(), snapshot.frame_size));
            self.last = Some(row);
            self.phase = "approaching";
            return Ok("accelerate");
        }
        let previous = self.last.clone().expect("a decision before this one");
        let dt = row.acquired_at - previous.acquired_at;
        if dt <= 0.0 || dt > self.max_observation_gap || row.acquisition_sequence <= previous.acquisition_sequence {
            return fail("Observation gap exceeded or acquisition repeated");
        }
        if (row.distance - previous.distance).abs() > self.max_speed * dt + 30.0 {
            return fail("Impossible distance change");
        }
        if self.phase == "approaching" && row.distance > previous.distance + 3.0 {
            return fail("Target is not closing");
        }
        if self.phase == "approaching" && row.speed > 5.0 && previous.speed > 5.0 && row.distance >= previous.distance - 2.0 {
            return fail("Approach stalled or tangent");
        }
        if self.phase == "complete" {
            if row.speed != 0.0 {
                return fail("Previously observed stop no longer holds");
            }
            self.final_observation = Some(row.clone());
            self.last = Some(row);
            return Ok("complete");
        }
        if self.phase == "approaching" && row.distance <= self.brake_at {
            self.phase = "braking";
            self.brake_samples = 0;
            self.brake_acknowledged = false;
            self.brake_progress_at = row.acquired_at;
            self.minimum_brake_speed = row.speed;
            self.brake = Some(row.clone());
            self.last = Some(row);
            return Ok("brake");
        }
        if self.phase == "braking" && row.speed == 0.0 {
            // This is a new acquisition, not an input acknowledgement or cached zero.
            let brake = self.brake.as_ref().expect("braking has a brake observation");
            if row.speed_observed_at <= brake.acquired_at {
                return fail("Stop requires speed observed after the brake decision");
            }
            self.final_observation = Some(row.clone());
            self.last = Some(row);
            self.phase = "complete";
            return Ok("complete");
        }
        if self.phase == "braking" {
            let brake = self.brake.as_ref().expect("braking has a brake observation");
            let elapsed = row.acquired_at - brake.acquired_at;
            let samples = self.brake_samples + 1;
            if row.speed > previous.speed + 0.3 {
                return fail("Braking speed increased; stop input not holding");
            }
            let (mut minimum, mut progress_at, mut acknowledged) = (self.minimum_brake_speed, self.brake_progress_at, self.brake_acknowledged);
            if row.speed <= minimum - 0.5 {
                (minimum, progress_at, acknowledged) = (row.speed, row.acquired_at, true);
            }
            if !acknowledged && (samples >= 2 || elapsed >= self.brake_ack) {
                return fail("Brake not acknowledged within two samples / four seconds");
            }
            if acknowledged && row.acquired_at - progress_at >= self.brake_ack {
                return fail("Braking stalled without further deceleration");
            }
            if elapsed >= self.max_braking {
                return fail("Braking exceeded the time limit without verified zero");
            }
            self.brake_samples = samples;
            self.minimum_brake_speed = minimum;
            self.brake_progress_at = progress_at;
            self.brake_acknowledged = acknowledged;
        }
        self.last = Some(row);
        Ok("continue")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracking::tests::snapshot;
    use serde_json::json;

    fn frame(sequence: u64, at: f64, distance: f64, speed: f64) -> Snapshot {
        snapshot(sequence, at, &[("distance", json!(distance)), ("speed", json!(speed)), ("asteroid_selected", json!(true)),
                                 ("target_identity", json!("asteroid:a")), ("target_portrait", json!(vec![2; 144]))])
    }

    #[test]
    fn a_full_approach_accelerates_brakes_and_completes_on_a_fresh_zero() {
        let mut policy = ApproachPolicy::default_bounds().unwrap();
        assert_eq!(policy.decide(&frame(1, 0.0, 1400.0, 0.0), 0.0), Ok("accelerate"));
        assert_eq!(policy.decide(&frame(2, 2.0, 1340.0, 30.0), 2.0), Ok("continue"));
        assert_eq!(policy.decide(&frame(3, 4.0, 1260.0, 44.0), 4.0), Ok("continue"));
        assert_eq!(policy.decide(&frame(4, 6.0, 1180.0, 44.0), 6.0), Ok("continue"));
        assert_eq!(policy.decide(&frame(5, 8.0, 1100.0, 44.0), 8.0), Ok("continue"));
        assert_eq!(policy.decide(&frame(6, 10.0, 1020.0, 44.0), 10.0), Ok("continue"));
        assert_eq!(policy.decide(&frame(7, 12.0, 940.0, 44.0), 12.0), Ok("continue"));
        assert_eq!(policy.decide(&frame(8, 14.0, 880.0, 44.0), 14.0), Ok("brake"));
        assert_eq!(policy.decide(&frame(9, 16.0, 850.0, 20.0), 16.0), Ok("continue"));
        assert_eq!(policy.decide(&frame(10, 18.0, 845.0, 0.0), 18.0), Ok("complete"));
        assert_eq!(policy.decide(&frame(11, 20.0, 845.0, 0.0), 20.0), Ok("complete"));
        assert_eq!(policy.decide(&frame(12, 22.0, 845.0, 1.0), 22.0), Err(PolicyError("Previously observed stop no longer holds".into())));
    }

    #[test]
    fn refusals_carry_pythons_messages() {
        let err = |p: &mut ApproachPolicy, s: Snapshot, now: f64| p.decide(&s, now).unwrap_err().0;
        let mut policy = ApproachPolicy::default_bounds().unwrap();
        assert_eq!(err(&mut policy, frame(1, 0.0, 1000.0, 0.0), 0.0), "Initial target too close for full-speed approach");
        assert_eq!(err(&mut policy, frame(1, 0.0, 1400.0, 3.0), 0.0), "Approach must start stopped");
        assert_eq!(err(&mut policy, frame(1, 0.0, 1400.0, 0.0), 3.0), "Stale HUD observation");
        assert_eq!(err(&mut policy, frame(1, 0.0, 1400.0, 45.0), 0.0), "Invalid speed");
        policy.decide(&frame(1, 0.0, 1400.0, 0.0), 0.0).unwrap();
        assert_eq!(err(&mut policy, frame(2, 2.0, 1200.0, 0.0), 2.0), "Impossible distance change");
        assert_eq!(err(&mut policy, frame(1, 2.0, 1390.0, 0.0), 2.0), "Observation gap exceeded or acquisition repeated");
        assert_eq!(err(&mut policy, frame(2, 2.0, 1404.0, 0.0), 2.0), "Target is not closing");
        let other = snapshot(2, 2.0, &[("distance", json!(1390)), ("speed", json!(5)), ("asteroid_selected", json!(true)),
                                       ("target_identity", json!("asteroid:b")), ("target_portrait", json!(vec![2; 144]))]);
        assert_eq!(err(&mut policy, other, 2.0), "Selected target changed");
        let missing = snapshot(2, 2.0, &[("distance", json!(1390))]);
        assert_eq!(err(&mut policy, missing, 2.0), "Missing or invalid speed");
        assert_eq!(ApproachPolicy::new(500.0, 250.0, 44.0, 2.0, 4.0, 30.0, 4.0).unwrap_err().0, "Brake threshold must be 600..1400 m");
    }

    #[test]
    fn a_brake_that_does_not_slow_the_ship_is_refused() {
        let mut policy = ApproachPolicy::default_bounds().unwrap();
        policy.decide(&frame(1, 0.0, 1160.0, 0.0), 0.0).unwrap();
        assert_eq!(policy.decide(&frame(2, 2.0, 1100.0, 30.0), 2.0), Ok("continue"));
        assert_eq!(policy.decide(&frame(3, 4.0, 1020.0, 40.0), 4.0), Ok("continue"));
        assert_eq!(policy.decide(&frame(4, 6.0, 940.0, 40.0), 6.0), Ok("continue"));
        assert_eq!(policy.decide(&frame(5, 8.0, 860.0, 40.0), 8.0), Ok("brake"));
        assert_eq!(policy.decide(&frame(6, 10.0, 790.0, 40.0), 10.0), Ok("continue"));
        assert_eq!(policy.decide(&frame(7, 12.0, 720.0, 40.0), 12.0).unwrap_err().0, "Brake not acknowledged within two samples / four seconds");
    }
}
