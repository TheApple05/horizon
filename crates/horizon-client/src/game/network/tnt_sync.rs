//! Server-side synched entity data emission and client-side application for
//! `PrimedTnt` (`DATA_FUSE_ID` = 8, `DATA_BLOCK_STATE_ID` = 9).

use horizon_protocol::entity_data::{Value, serializer};
use horizon_world::registry::{BlockRegistry, BlockStateId};

impl super::Game<'_> {
    /// A fuse-only update is common on every tick. Slot 8 also holds the
    /// value of an orb and the hurt time of a vehicle. Require the live
    /// tracker and its actual projectile row to agree before bypassing
    /// the searches of unrelated families.
    pub(super) fn apply_tnt_fuse(&mut self, id: i32, values: &[(u8, i32, Value)]) -> bool {
        let [(8, serializer::INT, value @ Value::Int(fuse))] = values else {
            return false;
        };
        if self.tracked_entity_kind(id) != super::remote::TrackedKind::Tnt
            || self.remote.as_ref().is_some_and(|r| r.entity_id == id)
        {
            return false;
        }
        let Some(i) = self
            .tnt_index
            .find_consecutive(self.tnts.compact(), |t| t.id, id as u32)
        else {
            return false;
        };
        let before = self.tnts.stamp();
        apply_tnt_data(&mut self.tnts[i], 8, value, self.pack.assets.registry);
        self.tnt_picks
            .get_mut()
            .same_positions(before, self.tnts.stamp());
        self.entity_draw
            .tnt
            .same_positions(before, self.tnts.stamp(), Some((i, *fuse)));
        true
    }
}

/// Apply one `SetEntityData` entry to a remote `PrimedTnt`.
///
/// Unknown or out-of-range block-state IDs are ignored; receiving the default
/// `minecraft:tnt` block state clears any custom override back to `None`.
pub(super) fn apply_tnt_data(
    tnt: &mut super::tnt::PrimedTnt,
    index: u8,
    value: &Value,
    registry: &BlockRegistry,
) {
    match (index, value) {
        // PrimedTnt.DATA_FUSE_ID.
        (8, Value::Int(fuse)) => tnt.fuse = *fuse,
        // PrimedTnt.DATA_BLOCK_STATE_ID.
        (9, Value::Id(raw)) => {
            let Some(state) = u32::try_from(*raw).ok().map(BlockStateId) else {
                return;
            };
            if registry.state(state).is_none() {
                return;
            }
            tnt.block_state =
                (Some(state) != registry.default_state("minecraft:tnt")).then_some(state);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client::join_seq::JoinSeq;
    use horizon_core::{geometry::Vec3, nbt::Tag};

    #[test]
    fn primed_tnt_block_state_and_fuse_are_synched_with_defaults() {
        let default_tnt = BlockStateId(10);
        let stone = BlockStateId(42);
        let mut rows = horizon_client::lan::entity::States::default();
        let custom = rows.add_tnt(1, 1, JoinSeq::next(), 40, Some(stone), Some(default_tnt));
        assert_eq!(
            custom.meta,
            vec![
                (8, serializer::INT, Value::Int(40)),
                (9, serializer::BLOCK_STATE, Value::Id(42)),
            ]
        );
        assert_eq!(
            custom.defaults,
            vec![
                (8, serializer::INT, Value::Int(80)),
                (9, serializer::BLOCK_STATE, Value::Id(10)),
            ]
        );

        rows.clear();
        let plain = rows.add_tnt(2, 2, JoinSeq::next(), 80, None, Some(default_tnt));
        assert!(plain.meta.is_empty());
        assert_eq!(
            plain.defaults,
            vec![
                (8, serializer::INT, Value::Int(80)),
                (9, serializer::BLOCK_STATE, Value::Id(10)),
            ]
        );

        // Explicitly setting the default TNT state matches plain TNT and
        // still carries the default so resetting from a custom state syncs.
        let defaults = plain.defaults.clone();
        rows.clear();
        let reset = rows.add_tnt(
            1,
            1,
            JoinSeq::next(),
            80,
            Some(default_tnt),
            Some(default_tnt),
        );
        assert!(reset.meta.is_empty());
        assert_eq!(reset.defaults, defaults);
    }

    #[test]
    fn tnt_tracking_reuse_clears_prior_flags_and_handles_new_defaults_and_custom_entries() {
        use horizon_client::lan::entity::States;

        let mut rows = States::default();
        let default = Some(BlockStateId(10));
        let stone = Some(BlockStateId(42));
        for (n, (fuse, block, registry)) in [
            (75, None, default),
            (74, None, default),
            (73, default, default),
            (72, None, stone),
            (71, None, stone),
            (70, default, stone),
            (80, default, None),
            (69, None, None),
            (68, None, default),
            (80, None, default),
        ]
        .into_iter()
        .enumerate()
        {
            rows.clear();
            let id = (n + 1) as i32;
            let row = rows.add_tnt(id, id as u128, JoinSeq::next(), fuse, block, registry);
            let mut fresh = States::default();
            assert_eq!(
                row,
                fresh.add_tnt(id, id as u128, JoinSeq::next(), fuse, block, registry)
            );
            row.forced_meta[0] = 1 << 9;
            row.on_ground = true;
            row.velocity = [0.01; 3];
            row.precise = true;
            if n == 3 {
                row.meta.push((0, serializer::BYTE, Value::Byte(0x20)));
            }
        }
    }

    #[test]
    fn tnt_entity_data_applies_custom_resets_default_and_ignores_unknown() {
        let registry = BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
            (
                "states",
                Tag::List(vec![
                    Tag::String("minecraft:tnt".into()),
                    Tag::String("minecraft:stone".into()),
                    Tag::compound([
                        ("id", Tag::String("minecraft:tnt".into())),
                        (
                            "properties",
                            Tag::compound([("unstable", Tag::String("true".into()))]),
                        ),
                    ]),
                ]),
            ),
            (
                "defaults",
                Tag::compound([
                    ("minecraft:tnt", Tag::Int(0)),
                    ("minecraft:stone", Tag::Int(1)),
                ]),
            ),
        ]))
        .unwrap();

        let mut tnt = super::super::tnt::PrimedTnt {
            size_answer: None,
            ticks: 0,
            attachment_lifetime: Default::default(),
            rotation: [0.0, 0.0],
            join: Default::default(),
            id: 7,
            position: Vec3::ZERO,
            previous: Vec3::ZERO,
            velocity: Vec3::ZERO,
            fuse: 80,
            on_ground: false,
            support: Default::default(),
            fall_distance: 0.0,
            stuck: Vec3::ZERO,
            in_water: false,
            owner: None,
            guest: None,
            primer: None,
            no_gravity: false,
            power: 4.0,
            used_portal: false,
            block_state: None,
        };

        // Fuse and custom block state apply.
        apply_tnt_data(&mut tnt, 8, &Value::Int(25), &registry);
        apply_tnt_data(&mut tnt, 9, &Value::Id(1), &registry);
        assert_eq!(tnt.fuse, 25);
        assert_eq!(tnt.block_state, Some(BlockStateId(1)));

        // Non-default TNT block state (unstable=true) is preserved as custom.
        apply_tnt_data(&mut tnt, 9, &Value::Id(2), &registry);
        assert_eq!(tnt.block_state, Some(BlockStateId(2)));

        // Out-of-range and negative block-state IDs are ignored.
        apply_tnt_data(&mut tnt, 9, &Value::Id(999), &registry);
        assert_eq!(tnt.block_state, Some(BlockStateId(2)));
        apply_tnt_data(&mut tnt, 9, &Value::Id(-1), &registry);
        assert_eq!(tnt.block_state, Some(BlockStateId(2)));

        // Default minecraft:tnt block state clears the custom override back to None.
        apply_tnt_data(&mut tnt, 9, &Value::Id(0), &registry);
        assert_eq!(tnt.block_state, None);
    }
}
