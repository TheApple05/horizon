//! An emote on a player model: the engine's pose hook (`BodyPose`), which names no cosmetics
//! type, and keeping it on a model's bones without replacing an emote already playing there.

use crate::Playing;
use horizon_platform::hooks::{BodyPose, PlayerModels};
use std::sync::Arc;

/// An emote on a player's model: the engine's pose hook (`BodyPose`), which names no cosmetics
/// type.
#[derive(Debug)]
struct EmotePose(Playing);

impl BodyPose for EmotePose {
    fn pose(&self, age: f32, at_rest: &[[f32; 9]; 6], poses: &mut [[f32; 9]; 6]) -> bool {
        let (Some(emote), Some((t, weight))) = (&self.0.item.emote, self.0.at(age)) else {
            return false;
        };
        emote.pose_body(t, weight, at_rest, poses);
        true
    }
}

/// The emote a model's pose plays, if it is one.
pub fn pose_playing(pose: Option<&Arc<dyn BodyPose>>) -> Option<&Playing> {
    let any: &dyn std::any::Any = &**pose?;
    any.downcast_ref::<EmotePose>().map(|e| &e.0)
}

/// The pose that plays `next` where `now` is laid, unless it plays that already (None: keep
/// it; a new one allocates).
fn replaced(
    now: Option<&Arc<dyn BodyPose>>,
    next: Option<Playing>,
) -> Option<Option<Arc<dyn BodyPose>>> {
    let same = match (pose_playing(now), &next) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            Arc::ptr_eq(&a.item, &b.item) && a.start == b.start && a.stop == b.stop
        }
        _ => false,
    };
    (!same).then(|| next.map(|p| Arc::new(EmotePose(p)) as Arc<dyn BodyPose>))
}

/// Makes a player's emote pose `next`, unless it plays that already.
pub fn set_emote_playing(emote: &mut Option<Arc<dyn BodyPose>>, next: Option<Playing>) {
    if let Some(pose) = replaced(emote.as_ref(), next) {
        *emote = pose;
    }
}

/// Makes model `id` play `next`, unless it plays that already.
pub fn set_model_playing(models: &mut dyn PlayerModels, id: u32, next: Option<Playing>) {
    if let Some(pose) = replaced(models.body_pose(id), next) {
        models.set_body_pose(id, pose);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Item;

    #[test]
    fn an_emote_poses_the_body_over_the_animation_until_it_ends() {
        // The right arm up to 90° about z at tick 10, the body hopping 4 px.
        let item = Item::parse(
            br#"{"format": 1, "id": "up", "slot": "emote", "parts": [],
                "emote": {"length": 20, "blend": 0, "tracks": [
                  {"part": "right_arm", "keys": [{"t": 10, "rotation": [0, 0, 90]}]},
                  {"part": "root", "keys": [{"t": 0, "offset": [0, -4, 0]}]}]}}"#,
        )
        .unwrap();
        let rest = |x: f32, y: f32| [x, y, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let mut at_rest = [rest(0.0, 0.0); 6];
        at_rest[2] = rest(-5.0, 2.0);
        // What the walk animation did: the head looks aside, the arm swings.
        let mut poses = at_rest;
        poses[0][4] = 0.4;
        poses[2][3] = 0.7;
        let pose = EmotePose(Playing {
            item: Arc::new(item),
            start: 100.0,
            stop: None,
        });
        assert!(pose.pose(110.0, &at_rest, &mut poses));
        let arm = poses[2];
        assert!(
            (arm[5] - std::f32::consts::FRAC_PI_2).abs() < 1e-5 && arm[3].abs() < 1e-5,
            "{arm:?}"
        );
        assert!((arm[0] + 5.0).abs() < 1e-5 && (arm[1] - (2.0 - 4.0)).abs() < 1e-5);
        // The head keeps looking aside, lifted with the body.
        let head = poses[0];
        assert!((head[4] - 0.4).abs() < 1e-5 && (head[1] + 4.0).abs() < 1e-5);
        // Past its end the emote poses nothing.
        assert!(!pose.pose(125.0, &at_rest, &mut poses));
    }
}
