use super::{Entity, EntityHandle};
use crate::game::native_entity_refs::tests::with_game;
use horizon_core::geometry::Vec3;

/// The blast's walk steps over what is out of reach exactly as if it had been
/// handed each one and skipped it, while entities leave and join under it.
#[test]
#[ignore = "daily"]
fn passing_over_entities_walks_as_skipping_each_does() {
    with_game(|game| {
        let spawn = |game: &mut crate::game::Game<'_>, i: i32| {
            let (kind, nbt) = match i % 7 {
                0 => ("minecraft:item", "{Item:{id:\"minecraft:stone\",count:1}}"),
                1 => ("minecraft:arrow", "{}"),
                _ => ("minecraft:tnt", "{fuse:80s}"),
            };
            // Runs of near and far, some across a whole list.
            let x = if i % 11 < 2 { 0.5 } else { 40.5 };
            game.summon_with_nbt(kind, [x, 70.0, 0.5], nbt).unwrap();
        };
        for i in 0..60 {
            spawn(game, i);
        }
        game.lan_assign_ids();
        let far = |p: Vec3| p.x > 10.0;
        // A spatially restricted blast must return the same storage order.
        // A velocity write leaves its bounds valid. A callback moving a later
        // TNT into reach before the next push must invalidate them.
        for move_later in [false, true] {
            let mut full = game.entity_id_cursor();
            let mut boxed = game.entity_id_cursor();
            boxed.narrow_tnt(&game.tnts, [0.5, 70.0, 0.5], 10.0, far);
            let mut pushes = 0;
            loop {
                let expected = game.next_entity_id(&mut full, far);
                assert_eq!(game.next_entity_id(&mut boxed, far), expected);
                let Some((_, handle)) = expected else { break };
                if let EntityHandle::Tnt(i) = handle {
                    pushes += 1;
                    if move_later && pushes == 2 {
                        let later = (i + 1..game.tnts.len())
                            .find(|&k| far(game.tnts[k].position))
                            .unwrap();
                        game.tnts[later].position.x = 0.5;
                        assert!(boxed.remaining_tnt(&game.tnts).is_none());
                    }
                    boxed.push_tnt(&mut game.tnts, i, Vec3::new(1.0, 0.0, 0.0));
                }
            }
            assert!(pushes > 2);
        }
        // Taking the callback-free tail must advance only the TNT list.
        // Check both its order and where the mixed walk resumes.
        for sparse in [false, true] {
            let mut full = game.entity_id_cursor();
            let mut boxed = game.entity_id_cursor();
            if sparse {
                boxed.narrow_tnt(&game.tnts, [0.5, 70.0, 0.5], 10.0, far);
            } else {
                boxed.scan_tnt(&game.tnts, far);
            }
            let mut batched = 0;
            loop {
                let expected = game.next_entity_id(&mut full, far);
                assert_eq!(game.next_entity_id(&mut boxed, far), expected);
                let Some((_, handle)) = expected else { break };
                if let EntityHandle::Tnt(_) = handle {
                    for i in boxed.remaining_tnt(&game.tnts).unwrap() {
                        let t = &game.tnts[i];
                        assert_eq!(
                            game.next_entity_id(&mut full, far),
                            Some((t.id(), EntityHandle::Tnt(i)))
                        );
                        batched += 1;
                    }
                }
            }
            assert!(batched > 1);
        }
        let mut each = game.entity_id_cursor();
        let mut passing = game.entity_id_cursor();
        passing.narrow_tnt(&game.tnts, [0.5, 70.0, 0.5], 10.0, far);
        for step in 0.. {
            let expected = loop {
                let Some((id, handle)) = game.next_entity_id(&mut each, |_| false) else {
                    break None;
                };
                if matches!(handle, EntityHandle::Projectile(_))
                    || !far(with_entity!(game, handle, e => Entity::position(e)))
                {
                    break Some((id, handle));
                }
            };
            assert_eq!(
                game.next_entity_id(&mut passing, far),
                expected,
                "step {step}"
            );
            if expected.is_none() {
                assert!(step > 5, "the walk returned near entities and arrows");
                break;
            }
            // The next of a list, or one further on, leaves; another joins.
            if step % 3 == 0 && game.tnts.len() > 4 {
                game.tnts.remove((step * 5) % game.tnts.len());
                spawn(game, 2 + step as i32);
                game.lan_assign_ids();
            }
        }
    });
}
