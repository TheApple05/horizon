//! The entities the server has shown the client, as the last packets said them, so a recording
//! that starts mid-session can open with them. The client turns an `AddEntity` into its own mob,
//! object and player state and keeps neither the entity's UUID, its raw synched data nor its
//! equipment slots, so they cannot be rebuilt from that state; this keeps the packets' content
//! instead. It is cheap: one small record per entity, updated by the packets the session already
//! handles, with no work per tick.
use horizon_protocol::{
    buf::{pack_degrees, unpack_degrees},
    entity_data::Value,
    item::Stack,
    packets::play::{
        self, AddEntity, AttributeSnapshot, Clientbound as C, SetEntityData, SetEntityLink,
        SetEquipment, SetPassengers, UpdateAttributes,
    },
};
use indexmap::IndexMap;
use std::borrow::Cow;

/// One entity as the server last described it.
#[derive(Clone, Debug)]
struct Entity {
    /// The `AddEntity` that created it, with the position, rotation, head rotation and motion
    /// kept at their latest values.
    add: AddEntity,
    /// The position codec's base (`Entity.getPositionCodec`): where the server last reported the
    /// entity (`AddEntity`, a move, a position sync), which the next move's delta counts from. A
    /// teleport or a minecart step moves `add.position` but not this.
    base: [f64; 3],
    /// Its synched data by entry index.
    data: Cow<'static, [(u8, i32, Value)]>,
    /// These arrive independently of movement and metadata. TNT, arrows and
    /// dropped items generally need none of them.
    details: Option<Box<Details>>,
}

#[derive(Clone, Debug, Default)]
struct Details {
    /// Its worn and held items by `EquipmentSlot` ordinal.
    equipment: Vec<(u8, Option<Stack>)>,
    /// Its attributes by registry id. Not part of [`EntityMirror::packets`].
    attributes: Vec<AttributeSnapshot>,
    /// Who holds its lead.
    leash_holder: Option<i32>,
    /// What rides it.
    passengers: Vec<i32>,
}

/// The entities of one session's level.
#[derive(Clone, Debug, Default)]
pub struct EntityMirror {
    entities: IndexMap<i32, Entity>,
    /// Only a hint. Entity ids may be sparse, reused or arrive in any order.
    next_data: usize,
}

impl EntityMirror {
    /// Preallocate storage only. Replay order and the data cursor stay intact.
    pub fn reserve_rows(&mut self, total: usize) {
        let _ = self
            .entities
            .try_reserve_exact(total.saturating_sub(self.entities.len()));
    }

    /// Movement, velocity and data can follow each other for a row, then
    /// move on in pairing order. Confirm the actual key
    /// before using its dense slot, including after a swap or fresh level.
    fn update_row(&mut self, id: i32) -> Option<&mut Entity> {
        let at = if self
            .entities
            .get_index(self.next_data)
            .is_some_and(|(key, _)| *key == id)
        {
            self.next_data
        } else if self.next_data > 0
            && self
                .entities
                .get_index(self.next_data - 1)
                .is_some_and(|(key, _)| *key == id)
        {
            self.next_data - 1
        } else {
            self.entities.get_index_of(&id)?
        };
        self.next_data = at + 1;
        self.entities.get_index_mut(at).map(|(_, value)| value)
    }

    /// Merge a decoded metadata update in packet order, including when
    /// the receiving queue kept a single counter inline.
    pub fn apply_data(&mut self, id: i32, values: &[(u8, i32, Value)]) {
        if let Some(entity) = self.update_row(id) {
            // A single entry may replace only its own slot. A second
            // field or a custom value keeps the ordinary ordered merge.
            if matches!(entity.data.as_ref(), [] | [(8, ..)])
                && let Some(data) = crate::lan::entity::shared_counter(values)
            {
                entity.data = Cow::Borrowed(data);
                return;
            }
            for value in values {
                let data = entity.data.to_mut();
                match data.iter_mut().find(|(index, ..)| *index == value.0) {
                    // An update that says what is held already costs nothing.
                    Some(held) if *held == *value => {}
                    Some(held) => *held = value.clone(),
                    None => data.push(value.clone()),
                }
            }
        }
    }

    /// Takes what `packet` says about the entities in view. The session [`clear`](Self::clear)s
    /// the mirror when the client drops its level: a respawn in the same level keeps its
    /// entities, so it must not.
    pub fn apply(&mut self, packet: &C) {
        match packet {
            C::AddEntity(p) => {
                self.entities.insert(
                    p.id,
                    Entity {
                        add: p.clone(),
                        base: p.position,
                        data: Cow::default(),
                        details: None,
                    },
                );
            }
            C::RemoveEntities(p) => {
                // Nearly all copies can retire together. For a dense id
                // range, mark the packet's ids and keep the survivors in
                // pairing order. Never size a table from a remote id alone.
                let n = self.entities.len();
                if n >= 1024
                    && p.ids.len() >= n.div_ceil(4)
                    && let (Some(&lo), Some(&hi)) = (p.ids.iter().min(), p.ids.iter().max())
                    && (hi.abs_diff(lo) as usize) < n.saturating_mul(8)
                {
                    let mut removed = vec![false; hi.abs_diff(lo) as usize + 1];
                    for id in &p.ids {
                        removed[id.abs_diff(lo) as usize] = true;
                    }
                    self.entities.retain(|id, _| {
                        !(lo..=hi).contains(id) || !removed[id.abs_diff(lo) as usize]
                    });
                } else {
                    for id in &p.ids {
                        self.entities.swap_remove(id);
                    }
                }
            }
            C::SetEntityData(SetEntityData { id, values }) => self.apply_data(*id, values),
            C::SetEquipment(SetEquipment { id, slots }) => {
                if !slots.is_empty()
                    && let Some(entity) = self.entities.get_mut(id)
                {
                    let equipment = &mut entity.details.get_or_insert_default().equipment;
                    for slot in slots {
                        match equipment.iter_mut().find(|(s, _)| *s == slot.0) {
                            Some(held) if *held == *slot => {}
                            Some(held) => *held = slot.clone(),
                            None => equipment.push(slot.clone()),
                        }
                    }
                }
            }
            C::UpdateAttributes(UpdateAttributes { id, values }) => {
                if !values.is_empty()
                    && let Some(entity) = self.entities.get_mut(id)
                {
                    let attributes = &mut entity.details.get_or_insert_default().attributes;
                    for value in values {
                        let mut held = attributes.iter_mut();
                        match held.find(|held| held.attribute == value.attribute) {
                            Some(held) => held.clone_from(value),
                            None => attributes.push(value.clone()),
                        }
                    }
                }
            }
            C::SetEntityMotion(p) => {
                if let Some(entity) = self.update_row(p.id) {
                    entity.add.velocity = p.velocity;
                }
            }
            C::RotateHead(p) => {
                if let Some(entity) = self.update_row(p.id) {
                    entity.add.head_yaw = p.head_yaw;
                }
            }
            C::MoveEntityPos(play::MoveEntityPos(m))
            | C::MoveEntityPosRot(play::MoveEntityPosRot(m))
            | C::MoveEntityRot(play::MoveEntityRot(m)) => {
                if let Some(entity) = self.update_row(m.id) {
                    if let Some(delta) = &m.delta {
                        // handleMoveEntity: the delta counts from the codec's base, which
                        // then moves to the delta's end, and the entity with it.
                        entity.base = delta.end(entity.base);
                        entity.add.position = entity.base;
                    }
                    if let Some((yaw, pitch)) = m.rotation {
                        entity.add.yaw = yaw;
                        entity.add.pitch = pitch;
                    }
                }
            }
            C::EntityPositionSync(p) => {
                if let Some(entity) = self.update_row(p.id) {
                    entity.base = p.path.end();
                    entity.add.position = entity.base;
                    entity.add.yaw = pack_degrees(p.yaw);
                    entity.add.pitch = pack_degrees(p.pitch);
                }
            }
            C::TeleportEntity(p) => {
                if let Some(entity) = self.update_row(p.id) {
                    let at = entity.add.position;
                    let axis = |bit: i32, i: usize| {
                        if p.relatives & bit != 0 {
                            at[i] + p.position[i]
                        } else {
                            p.position[i]
                        }
                    };
                    entity.add.position = [
                        axis(play::relative::X, 0),
                        axis(play::relative::Y, 1),
                        axis(play::relative::Z, 2),
                    ];
                    let angle = |bit: i32, now: i8, new: f32| {
                        if p.relatives & bit != 0 {
                            pack_degrees(unpack_degrees(now) + new)
                        } else {
                            pack_degrees(new)
                        }
                    };
                    let motion = |bit: i32, now: f64, new: f64| {
                        if p.relatives & bit != 0 {
                            now + new
                        } else {
                            new
                        }
                    };
                    let now = entity.add.velocity;
                    entity.add.velocity = [
                        motion(play::relative::DELTA_X, now[0], p.delta[0]),
                        motion(play::relative::DELTA_Y, now[1], p.delta[1]),
                        motion(play::relative::DELTA_Z, now[2], p.delta[2]),
                    ];
                    entity.add.yaw = angle(play::relative::Y_ROT, entity.add.yaw, p.yaw);
                    entity.add.pitch = angle(play::relative::X_ROT, entity.add.pitch, p.pitch);
                }
            }
            // The steps carry absolute positions: the cart is where the last one puts it. The
            // codec base stays where the server last reported it.
            C::MoveMinecartAlongTrack(p) => {
                if let (Some(entity), Some(step)) = (self.entities.get_mut(&p.id), p.steps.last()) {
                    entity.add.position = step.position;
                    entity.add.velocity = step.movement;
                    entity.add.yaw = step.yaw;
                    entity.add.pitch = step.pitch;
                }
            }
            C::SetPassengers(SetPassengers {
                vehicle,
                passengers,
            }) => {
                if let Some(entity) = self.entities.get_mut(vehicle)
                    && (entity.details.is_some() || !passengers.is_empty())
                {
                    entity
                        .details
                        .get_or_insert_default()
                        .passengers
                        .clone_from(passengers);
                }
            }
            C::SetEntityLink(SetEntityLink { source, dest }) => {
                if let Some(entity) = self.entities.get_mut(source)
                    && (entity.details.is_some() || *dest != 0)
                {
                    entity.details.get_or_insert_default().leash_holder =
                        (*dest != 0).then_some(*dest);
                }
            }
            _ => {}
        }
    }

    /// Forgets every entity: the client's level is gone and the server shows its entities again.
    pub fn clear(&mut self) {
        self.entities.clear();
        self.next_data = 0;
    }

    /// The synched data the server sent for `id`, `None` until some arrived. The server leaves out
    /// an entry at its default (`SynchedEntityData.getNonDefaultValues`).
    pub fn data(&self, id: i32) -> Option<&[(u8, i32, Value)]> {
        let data = &self.entities.get(&id)?.data;
        (!data.is_empty()).then_some(data)
    }

    /// The attributes the server sent for `id`, `None` until some arrived. The server leaves out
    /// one the entity never had an instance of.
    pub fn attributes(&self, id: i32) -> Option<&[AttributeSnapshot]> {
        let attributes = &self.entities.get(&id)?.details.as_ref()?.attributes;
        (!attributes.is_empty()).then_some(attributes)
    }

    /// Whether the server sent what `id` wears and holds. It sends nothing for empty slots.
    pub fn equipment_sent(&self, id: i32) -> bool {
        self.entities
            .get(&id)
            .and_then(|entity| entity.details.as_deref())
            .is_some_and(|details| !details.equipment.is_empty())
    }

    /// How many entities it holds.
    pub fn len(&self) -> usize {
        self.entities.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// The packets that show the entities as they stand: every `AddEntity` first (by id), at
    /// the position codec's base, then a teleport for each one that stands elsewhere (a
    /// teleport moves the entity, not the base, so the next move still lands where the server
    /// means), then their data, equipment, leads and riders, which need the entities to exist.
    pub fn packets(&self) -> Vec<C> {
        let mut ids: Vec<i32> = self.entities.keys().copied().collect();
        ids.sort_unstable();
        let mut out: Vec<C> = ids
            .iter()
            .map(|id| {
                let entity = &self.entities[id];
                C::AddEntity(AddEntity {
                    position: entity.base,
                    ..entity.add.clone()
                })
            })
            .collect();
        for id in &ids {
            let entity = &self.entities[id];
            if entity.add.position != entity.base {
                out.push(C::TeleportEntity(play::TeleportEntity {
                    id: *id,
                    position: entity.add.position,
                    delta: entity.add.velocity,
                    yaw: unpack_degrees(entity.add.yaw),
                    pitch: unpack_degrees(entity.add.pitch),
                    relatives: 0,
                    on_ground: false,
                }));
            }
        }
        for id in &ids {
            let entity = &self.entities[id];
            if !entity.data.is_empty() {
                out.push(C::SetEntityData(SetEntityData {
                    id: *id,
                    values: entity.data.to_vec(),
                }));
            }
            if let Some(details) = &entity.details
                && !details.equipment.is_empty()
            {
                out.push(C::SetEquipment(SetEquipment {
                    id: *id,
                    slots: details.equipment.clone(),
                }));
            }
        }
        for id in &ids {
            let Some(details) = &self.entities[id].details else {
                continue;
            };
            if let Some(dest) = details.leash_holder {
                out.push(C::SetEntityLink(SetEntityLink { source: *id, dest }));
            }
            if !details.passengers.is_empty() {
                out.push(C::SetPassengers(SetPassengers {
                    vehicle: *id,
                    passengers: details.passengers.clone(),
                }));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_protocol::packets::play::{
        EntityPositionSync, MoveEntity, PositionPath, RemoveEntities, RotateHead, SetEntityMotion,
        TeleportEntity, VecDelta,
    };

    fn add(id: i32, position: [f64; 3]) -> C {
        C::AddEntity(AddEntity {
            id,
            uuid: 0x1000 + id as u128,
            kind: 7,
            position,
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        })
    }

    fn added(packets: &[C], id: i32) -> AddEntity {
        packets
            .iter()
            .find_map(|p| match p {
                C::AddEntity(a) if a.id == id => Some(a.clone()),
                _ => None,
            })
            .expect("entity in the snapshot")
    }

    #[test]
    fn tnt_snapshot_keeps_each_fuse_and_custom_field_independent() {
        use horizon_protocol::entity_data::serializer;
        let mut mirror = EntityMirror::default();
        let fuse = |n| (8, serializer::INT, Value::Int(n));
        let custom = (9, serializer::BLOCK_STATE, Value::Id(33));
        let update = |id, values| C::SetEntityData(SetEntityData { id, values });
        for id in [5, 6] {
            mirror.apply(&add(id, [0.0; 3]));
            mirror.apply(&update(id, vec![fuse(60)]));
        }
        let original = mirror.clone();
        mirror.apply(&update(5, vec![custom.clone()]));
        mirror.apply(&update(5, vec![fuse(59)]));
        mirror.apply(&update(6, vec![fuse(128)]));
        assert_eq!(original.data(5).unwrap(), [fuse(60)]);
        assert_eq!(mirror.data(6).unwrap(), [fuse(128)]);
        let expected = [fuse(59), custom];
        assert_eq!(mirror.data(5).unwrap(), expected);
        assert!(mirror.packets().iter().any(|packet| {
            matches!(packet, C::SetEntityData(data) if data.id == 5 && data.values == expected)
        }));
    }

    #[test]
    fn tnt_removal_batches_preserve_replay_order_and_reused_ids() {
        let mut all = EntityMirror::default();
        for n in 1..=4096 {
            let mut packet = add(n, [0.0; 3]);
            if let C::AddEntity(p) = &mut packet {
                p.id = n - 256;
            }
            all.apply(&packet);
        }
        let mut single = all.clone();
        let mut ids: Vec<i32> = (-255..3841).rev().step_by(2).collect();
        ids.extend([-2, -2, 0, 4098]);
        for batch in [ids, vec![i32::MIN, i32::MAX, 123, 124, 0]] {
            for &id in &batch {
                single.apply(&C::RemoveEntities(RemoveEntities { ids: vec![id] }));
            }
            all.apply(&C::RemoveEntities(RemoveEntities { ids: batch }));
            assert_eq!(all.packets(), single.packets());
        }
        for mirror in [&mut single, &mut all] {
            mirror.apply(&add(124, [1.0; 3]));
            for id in [1, 3, 124] {
                mirror.apply(&C::SetEntityMotion(SetEntityMotion {
                    id,
                    velocity: [0.0, f64::from(id) / 512., 0.0],
                }));
                mirror.apply(&C::SetEntityData(SetEntityData {
                    id,
                    values: vec![(
                        8,
                        horizon_protocol::entity_data::serializer::INT,
                        Value::Int(id),
                    )],
                }));
            }
        }
        assert_eq!(all.packets(), single.packets());
    }

    #[test]
    fn reusing_a_recording_id_drops_attributes_gear_riders_and_lead() {
        let mut mirror = EntityMirror::default();
        let id = 10;
        mirror.apply(&add(id, [0.0; 3]));
        let attribute = |base| AttributeSnapshot {
            attribute: 2,
            base,
            modifiers: Vec::new(),
        };
        for base in [1.5, 2.75] {
            mirror.apply(&C::UpdateAttributes(UpdateAttributes {
                id,
                values: vec![attribute(base)],
            }));
        }
        mirror.apply(&C::SetEquipment(SetEquipment {
            id,
            slots: vec![(0, Some(Stack::new(100, 1)))],
        }));
        mirror.apply(&C::SetPassengers(SetPassengers {
            vehicle: id,
            passengers: vec![5],
        }));
        mirror.apply(&C::SetEntityLink(SetEntityLink {
            source: id,
            dest: 7,
        }));
        let saved = mirror.clone();
        assert!(mirror.equipment_sent(id));
        assert_eq!(mirror.attributes(id).unwrap(), &[attribute(2.75)]);
        // Clearing a rider or lead must preserve the other fields.
        mirror.apply(&C::SetPassengers(SetPassengers {
            vehicle: id,
            passengers: Vec::new(),
        }));
        mirror.apply(&C::SetEntityLink(SetEntityLink {
            source: id,
            dest: 0,
        }));
        assert!(matches!(
            mirror.packets().as_slice(),
            [C::AddEntity(_), C::SetEquipment(_)]
        ));
        assert_eq!(mirror.attributes(id).unwrap(), &[attribute(2.75)]);
        let replacement = add(id, [1.0; 3]);
        mirror.apply(&replacement);
        assert!(!mirror.equipment_sent(id));
        assert!(mirror.attributes(id).is_none());
        assert_eq!(mirror.packets(), [replacement]);
        assert!(matches!(
            saved.packets().as_slice(),
            [
                C::AddEntity(_),
                C::SetEquipment(_),
                C::SetEntityLink(_),
                C::SetPassengers(_)
            ]
        ));
    }

    #[test]
    fn data_and_equipment_merge_by_index_and_slot() {
        let mut mirror = EntityMirror::default();
        mirror.apply(&add(5, [0.0; 3]));
        mirror.apply(&C::SetEntityData(SetEntityData {
            id: 5,
            values: vec![(0, 0, Value::Byte(1)), (8, 3, Value::Float(20.0))],
        }));
        mirror.apply(&C::SetEntityData(SetEntityData {
            id: 5,
            values: vec![(0, 0, Value::Byte(0x20)), (9, 1, Value::Int(4))],
        }));
        mirror.apply(&C::SetEquipment(SetEquipment {
            id: 5,
            slots: vec![(0, Some(Stack::new(700, 1))), (5, Some(Stack::new(701, 1)))],
        }));
        mirror.apply(&C::SetEquipment(SetEquipment {
            id: 5,
            slots: vec![(0, None), (4, Some(Stack::new(702, 1)))],
        }));
        let packets = mirror.packets();
        let data = packets.iter().find_map(|p| match p {
            C::SetEntityData(d) => Some(d.clone()),
            _ => None,
        });
        let mut values = data.expect("data").values;
        values.sort_by_key(|v| v.0);
        assert_eq!(
            values,
            [
                (0, 0, Value::Byte(0x20)),
                (8, 3, Value::Float(20.0)),
                (9, 1, Value::Int(4)),
            ]
        );
        let equipment = packets.iter().find_map(|p| match p {
            C::SetEquipment(e) => Some(e.clone()),
            _ => None,
        });
        let mut slots = equipment.expect("equipment").slots;
        slots.sort_by_key(|s| s.0);
        assert_eq!(
            slots,
            [
                (0, None),
                (4, Some(Stack::new(702, 1))),
                (5, Some(Stack::new(701, 1))),
            ]
        );
    }

    #[test]
    fn an_entity_is_where_the_last_packets_left_it() {
        let mut mirror = EntityMirror::default();
        mirror.apply(&add(1, [10.0, 64.0, 10.0]));
        mirror.apply(&add(2, [0.0, 70.0, 0.0]));
        mirror.apply(&add(3, [5.0, 5.0, 5.0]));
        // 4096 units are one block.
        mirror.apply(&C::MoveEntityPosRot(play::MoveEntityPosRot(MoveEntity {
            id: 1,
            delta: Some(VecDelta::Linear([4096, 0, -8192])),
            rotation: Some((64, 16)),
            on_ground: true,
        })));
        mirror.apply(&C::RotateHead(RotateHead {
            id: 1,
            head_yaw: 32,
        }));
        mirror.apply(&C::SetEntityMotion(SetEntityMotion {
            id: 1,
            velocity: [0.5, 0.0, 0.0],
        }));
        mirror.apply(&C::EntityPositionSync(EntityPositionSync {
            id: 2,
            path: PositionPath::Linear([1.0, 2.0, 3.0]),
            yaw: 90.0,
            pitch: 45.0,
            head_yaw: 90.0,
            on_ground: false,
        }));
        // Relative to where it stood: x and z, with an absolute y; the yaw turns by 90 more.
        mirror.apply(&C::TeleportEntity(TeleportEntity {
            id: 3,
            position: [1.0, 100.0, -2.0],
            delta: [0.0, 0.25, 0.0],
            yaw: 90.0,
            pitch: 10.0,
            relatives: play::relative::X | play::relative::Z | play::relative::Y_ROT,
            on_ground: false,
        }));
        mirror.apply(&C::TeleportEntity(TeleportEntity {
            id: 3,
            position: [0.0, 0.0, 0.0],
            delta: [0.0, 0.5, 0.0],
            yaw: 90.0,
            pitch: 10.0,
            relatives: play::relative::X
                | play::relative::Y
                | play::relative::Z
                | play::relative::DELTA_Y
                | play::relative::Y_ROT,
            on_ground: false,
        }));
        let packets = mirror.packets();
        let one = added(&packets, 1);
        assert_eq!(one.position, [11.0, 64.0, 8.0]);
        assert_eq!((one.yaw, one.pitch, one.head_yaw), (64, 16, 32));
        assert_eq!(one.velocity, [0.5, 0.0, 0.0]);
        let two = added(&packets, 2);
        assert_eq!(two.position, [1.0, 2.0, 3.0]);
        assert_eq!(
            (two.yaw, two.pitch),
            (pack_degrees(90.0), pack_degrees(45.0))
        );
        // Teleports move the entity, not its codec base: it is added where the base is and
        // teleported to where it stands.
        let three = added(&packets, 3);
        assert_eq!(three.position, [5.0, 5.0, 5.0]);
        assert!(packets.iter().any(|p| matches!(p,
            C::TeleportEntity(t) if t.id == 3 && t.position == [6.0, 100.0, 3.0]
                && t.delta == [0.0, 0.75, 0.0] && t.relatives == 0)));
        assert_eq!(three.yaw, pack_degrees(180.0));
        assert_eq!(three.pitch, pack_degrees(10.0));
        // The first teleport set the motion; the second added to it.
        assert_eq!(three.velocity, [0.0, 0.75, 0.0]);
    }

    #[test]
    fn a_recording_started_after_a_teleport_keeps_the_codec_base() {
        let relative_move = C::MoveEntityPos(play::MoveEntityPos(MoveEntity {
            id: 1,
            delta: Some(VecDelta::Linear([4096, 0, 0])),
            rotation: None,
            on_ground: true,
        }));
        let mut live = EntityMirror::default();
        live.apply(&add(1, [10.0, 64.0, 10.0]));
        live.apply(&C::TeleportEntity(TeleportEntity {
            id: 1,
            position: [100.0, 64.0, 10.0],
            delta: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            relatives: 0,
            on_ground: false,
        }));
        // What a replay holds after the snapshot of this moment.
        let mut replay = EntityMirror::default();
        for packet in live.packets() {
            replay.apply(&packet);
        }
        // The server's next delta counts from where it last reported the entity: x = 10.
        live.apply(&relative_move);
        replay.apply(&relative_move);
        assert_eq!(added(&live.packets(), 1).position, [11.0, 64.0, 10.0]);
        assert_eq!(added(&replay.packets(), 1).position, [11.0, 64.0, 10.0]);
    }

    #[test]
    fn a_minecart_is_where_its_last_step_put_it() {
        let step = |x: f64| play::MinecartStep {
            position: [x, 64.0, 0.0],
            movement: [0.25, 0.0, 0.0],
            yaw: 16,
            pitch: 4,
            weight: 1.0,
        };
        let mut mirror = EntityMirror::default();
        mirror.apply(&add(1, [0.0, 64.0, 0.0]));
        mirror.apply(&C::MoveMinecartAlongTrack(play::MoveMinecartAlongTrack {
            id: 1,
            steps: vec![step(1.0), step(2.5)],
        }));
        let packets = mirror.packets();
        assert!(packets.iter().any(|p| matches!(p,
            C::TeleportEntity(t) if t.id == 1 && t.position == [2.5, 64.0, 0.0]
                && t.delta == [0.25, 0.0, 0.0])));
        assert_eq!(added(&packets, 1).position, [0.0, 64.0, 0.0]);
    }

    #[test]
    fn removed_entities_and_a_cleared_level_are_forgotten() {
        let mut mirror = EntityMirror::default();
        for id in 1..=3 {
            mirror.apply(&add(id, [0.0; 3]));
        }
        mirror.apply(&C::SetEntityData(SetEntityData {
            id: 2,
            values: vec![(0, 0, Value::Byte(1))],
        }));
        mirror.apply(&C::RemoveEntities(RemoveEntities { ids: vec![2, 9] }));
        let packets = mirror.packets();
        let mut ids: Vec<i32> = packets
            .iter()
            .filter_map(|p| match p {
                C::AddEntity(a) => Some(a.id),
                _ => None,
            })
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, [1, 3]);
        // Nothing of the removed entity's data survives.
        assert!(!packets.iter().any(|p| matches!(p, C::SetEntityData(_))));
        // An update for an entity the server never added is dropped, not kept for later.
        mirror.apply(&C::SetEntityData(SetEntityData {
            id: 2,
            values: vec![(0, 0, Value::Byte(1))],
        }));
        mirror.apply(&add(2, [0.0; 3]));
        assert!(
            !mirror
                .packets()
                .iter()
                .any(|p| matches!(p, C::SetEntityData(_)))
        );
        mirror.clear();
        assert!(mirror.is_empty());
    }

    #[test]
    fn leads_and_riders_follow_the_server_and_come_after_the_entities() {
        let mut mirror = EntityMirror::default();
        mirror.apply(&add(1, [0.0; 3]));
        mirror.apply(&add(2, [0.0; 3]));
        mirror.apply(&C::SetEntityLink(SetEntityLink { source: 1, dest: 2 }));
        mirror.apply(&C::SetPassengers(SetPassengers {
            vehicle: 2,
            passengers: vec![1, 77],
        }));
        let packets = mirror.packets();
        let last_add = packets
            .iter()
            .rposition(|p| matches!(p, C::AddEntity(_)))
            .unwrap();
        let link = packets
            .iter()
            .position(|p| matches!(p, C::SetEntityLink(_)))
            .unwrap();
        let riders = packets
            .iter()
            .position(|p| matches!(p, C::SetPassengers(_)))
            .unwrap();
        assert!(link > last_add && riders > last_add);
        assert!(packets.contains(&C::SetEntityLink(SetEntityLink { source: 1, dest: 2 })));
        assert!(packets.contains(&C::SetPassengers(SetPassengers {
            vehicle: 2,
            passengers: vec![1, 77]
        })));
        // The lead is cut and the rider gets off.
        mirror.apply(&C::SetEntityLink(SetEntityLink { source: 1, dest: 0 }));
        mirror.apply(&C::SetPassengers(SetPassengers {
            vehicle: 2,
            passengers: vec![],
        }));
        let packets = mirror.packets();
        assert!(
            !packets
                .iter()
                .any(|p| matches!(p, C::SetEntityLink(_) | C::SetPassengers(_)))
        );
    }
}
