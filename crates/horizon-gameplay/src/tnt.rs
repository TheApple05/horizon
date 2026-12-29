//! Primed TNT (`PrimedTnt`): 80-tick fuse, gravity and drag, and the move and
//! effect rules of one tick. The `Game` side (priming, explosion, rendering)
//! stays in `horizon-client`.
mod flight;
mod floor;
pub use floor::FlatFloors;

/// Last region certified entirely air on this client's immutable level.
/// Only the interior is useful. Leave two cells inside each section edge
/// for half-width, height and the original 1.01-cell contact margin.
struct ClientAir {
    low: [f64; 3],
    high: [f64; 3],
}

impl ClientAir {
    fn contains(&self, p: Vec3) -> bool {
        self.low[0] <= p.x
            && p.x <= self.high[0]
            && self.low[1] <= p.y
            && p.y <= self.high[1]
            && self.low[2] <= p.z
            && p.z <= self.high[2]
    }
}

use horizon_client::entity_rules::EntityRules;
use horizon_client::{Result, collisions::SceneCollisions, mobs::Who};
use horizon_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
};

/// Effects of a single completed TNT movement.
pub struct TntStep {
    pub tops: Vec<BlockPos>,
    pub landed: Option<f64>,
    /// Every cell touched by the move was certified to be the world's air
    /// state. Valid only before any intervening block or chunk change.
    pub swept_air: bool,
}

#[derive(Clone, Debug)]
pub struct PrimedTnt {
    /// Entity-owned registration metadata; content clones are detached.
    pub attachment_lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    /// `Entity.yRot` and `xRot` (`/tp`, `/data get ... Rotation`).
    pub rotation: [f32; 2],
    /// When it joined its list (`horizon_client::join_seq`); set by the list.
    pub join: horizon_client::join_seq::JoinSeq,
    /// The entity id a server tracks it by (0 until it is tracked).
    pub id: u32,
    pub position: Vec3,
    pub previous: Vec3,
    pub velocity: Vec3,
    /// Ticks lived, independent of the initial or synchronized fuse.
    pub ticks: u32,
    pub fuse: i32,
    pub on_ground: bool,
    pub support: horizon_world::ground_support::GroundState,
    /// `Entity.fallDistance` (`fall_distance` in its save).
    pub fall_distance: f64,
    /// `Entity.stuckSpeedMultiplier`: set by powder snow or a cobweb it is
    /// in, it scales the next move, which then starts from rest.
    pub stuck: Vec3,
    /// `Entity.wasTouchingWater`, from its last immersion update.
    pub in_water: bool,
    pub owner: Option<Who>,
    pub guest: Option<u32>,
    /// Player UUID captured before the priming guest can disconnect.
    pub primer: Option<u128>,
    /// `Entity.noGravity` (`NoGravity` in its save).
    pub no_gravity: bool,
    /// `PrimedTnt.explosionPower`: 4 by default, saved as `explosion_power`
    /// and clamped to 0..128 when read back.
    pub power: f32,
    /// `PrimedTnt.teleport`: set on the recreated entity, never saved to NBT.
    pub used_portal: bool,
    /// PrimedTnt.DATA_BLOCK_STATE_ID; None is the default TNT state.
    pub block_state: Option<horizon_world::registry::BlockStateId>,
    /// What `entity_size` answered for its standing pose and vanilla size (`EntityEvent.Size`):
    /// `dims` and `bounds` use it while it holds.
    pub size_answer: Option<horizon_client::pose::SizeAnswer>,
}
impl PrimedTnt {
    /// The live state encoded for each existing save view.
    pub fn block_state_nbt(
        &self,
        registry: &horizon_world::registry::BlockRegistry,
    ) -> horizon_core::nbt::Tag {
        self.block_state.map_or_else(
            || horizon_core::nbt::Tag::String("minecraft:tnt".into()),
            |state| horizon_client::entity_nbt::state_to_nbt(registry, state),
        )
    }

    /// `EntityTypes.TNT`'s `sized(0.98F, 0.98F)`, widened from the float.
    pub const SIZE: f64 = 0.98_f32 as f64;
    /// Vanilla `[width, height, eye_height]` (`EntityType.TNT`).
    pub fn vanilla_dims(&self) -> [f32; 3] {
        [Self::SIZE as f32, Self::SIZE as f32, 0.15_f32]
    }
    /// Effective `[width, height, eye_height]`, applying a holding `entity_size` answer.
    pub fn dims(&self) -> [f32; 3] {
        let vanilla = self.vanilla_dims();
        self.size_answer
            .and_then(|answer| answer.holds(mod_api::Pose::Standing, vanilla))
            .unwrap_or(vanilla)
    }
    pub fn width(&self) -> f32 {
        self.dims()[0]
    }
    pub fn height(&self) -> f32 {
        self.dims()[1]
    }
    pub fn eye_height(&self) -> f64 {
        f64::from(self.dims()[2])
    }
    pub fn bounds(&self) -> Aabb {
        let [w, height, _] = self.dims();
        let h = f64::from(w) / 2.0;
        Aabb::new(
            Vec3::new(self.position.x - h, self.position.y, self.position.z - h),
            Vec3::new(
                self.position.x + h,
                self.position.y + f64::from(height),
                self.position.z + h,
            ),
        )
    }
    /// `Entity.move`: a pending stuck multiplier is used up by the next move,
    /// which starts from rest. Returns it, for a move that scales its step by it.
    pub fn take_stuck(&mut self) -> Option<Vec3> {
        if self.stuck.length_squared() <= 1.0e-7 {
            return None;
        }
        self.velocity = Vec3::ZERO;
        Some(std::mem::replace(&mut self.stuck, Vec3::ZERO))
    }
    /// PowderSnowBlock.getCollisionShape: a top that holds it once it has
    /// fallen more than 2.5 blocks, read with [`Self::collision_context`].
    pub fn powder_snow_subject<'a>(
        &self,
        context: &'a horizon_world::native_load_context::LoopContext,
    ) -> horizon_client::collisions::PowderSnowSubject<'a> {
        horizon_client::collisions::PowderSnowSubject {
            fall_distance: self.fall_distance,
            ..Default::default()
        }
        .with_walkable(
            context,
            self.id,
            horizon_client::motion::powder_snow_walkable,
        )
    }
    pub fn collision_context(&self) -> horizon_world::collision_context::CollisionContext<'static> {
        horizon_world::collision_context::CollisionContext::for_entity(
            horizon_world::collision_context::CollisionEntity {
                identity: horizon_world::entity_obstruction::EntityIdentity(u64::from(self.id)),
                kind: horizon_world::collision_context::EntityContextKind::Other,
                y: self.position.y,
                descending: false,
                main_hand: None,
            },
            false,
        )
    }
    /// `Entity.updateFallDistanceAndCheckFallDamage` after a move that
    /// stepped `moved_y`: a step down adds to the fall in double, the whole
    /// fall then scales by the fluids multiplier (water zeroes it); landing
    /// forgets it. Returns the fall it landed with, when the caller runs the
    /// block's fallOn and posts HIT_GROUND.
    pub fn check_fall_damage(&mut self, moved_y: f64) -> Option<f64> {
        if moved_y < 0.0 {
            self.fall_distance -= moved_y;
        }
        if self.in_water {
            self.fall_distance *= 0.0;
        }
        let landed = (self.on_ground && self.fall_distance > 0.0).then_some(self.fall_distance);
        if self.on_ground {
            self.fall_distance = 0.0;
        }
        landed
    }
    /// Entity.applyEffectsFromBlocks for a move from `from` to here
    /// (`original` the step it asked for, when the move was recorded): powder
    /// snow and cobwebs it went through make it stuck, a bubble column lifts or
    /// drags it, and slime it stands on slows it, first. Returns the columns it
    /// is at the top of, which send their surface particles.
    pub fn apply_effects_from_blocks(
        &mut self,
        world: &horizon_client::world::World,
        assets: &horizon_client::assets::Assets,
        facts: &horizon_client::blocks::BlockFacts,
        collision: &horizon_world::block_collision::BlockCollisionRegistry<'_>,
        from: Vec3,
        original: Option<Vec3>,
        blocks: Option<&horizon_world::movement_properties::BoundMovementProperties>,
    ) -> Vec<BlockPos> {
        if self.on_ground {
            // SlimeBlock.stepOn, before the blocks it is inside.
            let p = horizon_client::entities::body_on_pos(
                world,
                facts,
                blocks,
                self.position,
                self.support.supporting_block,
                0.2,
            );
            let under = world.block(p.x, p.y, p.z);
            if &*facts.get(under).name == "minecraft:slime_block"
                && let Some(scale) = horizon_client::entities::slime_step_on_scale(self.velocity.y)
            {
                self.velocity.x *= scale;
                self.velocity.z *= scale;
            }
        }
        // Entity.checkInsideBlocks: a column pushes it from every block the
        // move went through, not only those its box ends in.
        let mut tops = Vec::new();
        let dims = horizon_client::pose::Dimensions::from_array(self.dims());
        // Only these act on TNT inside them: a move whose cells hold none is not swept.
        use horizon_items::blocks::contact::{BUBBLE_COLUMN, COBWEB, POWDER_SNOW};
        let near = horizon_client::block_contact::contacts_moving(
            world,
            facts,
            dims.bounds(from),
            dims.bounds(self.position),
        );
        if near & (BUBBLE_COLUMN | COBWEB | POWDER_SNOW) == 0 {
            return tops;
        }
        let effects = horizon_client::falling_block::apply_effects_from_blocks_of(
            horizon_client::falling_block::Effects {
                bounds: move |p| dims.bounds(p),
                from,
                to: self.position,
                original,
            },
            &mut self.velocity,
            &mut self.fall_distance,
            &mut tops,
            |p| {
                use horizon_client::falling_block::Inside;
                let state = world.block(p.x, p.y, p.z);
                // Plain air is none of them: the name and the column are not looked up.
                if state == world.air {
                    return Inside::Nothing;
                }
                match &*facts.get(state).name {
                    "minecraft:powder_snow" => Inside::PowderSnow,
                    "minecraft:cobweb" => Inside::Cobweb,
                    // `bubble_column_at` answers for no other block.
                    "minecraft:bubble_column" => horizon_client::motion::bubble_column_at(
                        world,
                        assets.registry,
                        facts,
                        collision,
                        p,
                    )
                    .map_or(Inside::Nothing, Inside::BubbleColumn),
                    _ => Inside::Nothing,
                }
            },
        );
        if let Some(multiplier) = effects.stuck {
            self.stuck = multiplier;
        }
        tops
    }
    fn clear_sweep(
        &self,
        world: &horizon_client::world::World,
        wanted: Vec3,
        border: Option<&horizon_core::geometry::border::BorderGeometry>,
        cache: Option<&mut Option<ClientAir>>,
    ) -> bool {
        if self.size_answer.is_some()
            || self.on_ground
            || !(0.0..=16_384.0).contains(&wanted.length_squared())
            || !self.position.is_finite()
        {
            return false;
        }
        if let Some(Some(last)) = cache.as_deref()
            && last.contains(self.position)
            && last.contains(self.position.add_vector(wanted))
            // The border check uses twice the greater swept width.
            && border.is_none_or(|b| {
                b.distance_to_border(self.position.x, self.position.z)
                    >= 2.0 * (1.0 + wanted.x.abs().max(wanted.z.abs()))
            })
        {
            return true;
        }
        let sweep = self.bounds().expand_towards(wanted);
        let (lo, hi) = horizon_client::block_contact::cells(sweep, -1.01);
        if !lo
            .iter()
            .chain(&hi)
            .all(|&p| (-1_000_000_000..1_000_000_000).contains(&p))
            || border.is_some_and(|b| {
                b.is_inside_close_to_border(self.position.x, self.position.z, sweep)
            })
            || horizon_client::block_contact::may_hold_near(world, lo, hi, |state| {
                state != world.air
            })
        {
            return false;
        }
        // may_hold_near certifies *whole* palettes. Outside the level
        // and in missing columns the same state fills a whole section
        // only when the height endpoints lie on section boundaries.
        if let Some(cache) = cache
            && (world.layout().min_y() | world.layout().max_y()) & 15 == 0
        {
            *cache = Some(ClientAir {
                low: lo.map(|v| f64::from(v & !15) + 2.01),
                high: hi.map(|v| f64::from(v | 15) - 1.01),
            });
        }
        true
    }

    /// Only client prediction can advance a set of TNT independently. Each
    /// worker sees the same immutable world and edits its own entities. On the
    /// server an explosion must affect every later move immediately. Keep
    /// listener calls and all removals in list order on the owning thread.
    pub fn tick_client_list(
        tnts: &mut horizon_client::join_seq::JoinList<Self>,
        world: &horizon_client::world::World,
        collision: &horizon_world::block_collision::BlockCollisionRegistry<'_>,
        assets: &horizon_client::assets::Assets,
        facts: &horizon_client::blocks::BlockFacts,
        fluids: &horizon_client::motion::FluidResources,
        context: &horizon_world::native_load_context::LoopContext,
        border: Option<&horizon_core::geometry::border::BorderGeometry>,
        blocks: Option<&horizon_world::movement_properties::BoundMovementProperties>,
        mut expired: impl FnMut(&Self),
    ) {
        let finish = |t: &Self| {
            if t.fuse <= 0 {
                expired(t);
                return false;
            }
            true
        };
        if tnts.len() >= 4096
            && context.side() == horizon_world::native_load_context::LoopSide::Client
            && [
                mod_api::HookId::BlockSpeedFactor,
                mod_api::HookId::PowderSnowWalkable,
                mod_api::HookId::FluidFlow,
            ]
            .into_iter()
            .all(|hook| {
                !mod_api::__private::has_scoped_hook(hook) && !mod_api::__private::listened(hook)
            })
            && !collision.may_collide(world.air)
            && fluids.fluid(world.air).kind() == horizon_world::fluid::FluidKind::Empty
            && let Some(blocks) = blocks
        {
            // Air has one bound speed factor throughout this generation.
            let speed =
                horizon_client::motion::air_speed_factor_at(world, blocks, context, Vec3::ZERO);
            let advance = |t: &mut Self, air: &mut Option<ClientAir>, floors: &mut FlatFloors| {
                let mut wanted = t.velocity;
                wanted.y -= t.get_gravity();
                if t.stuck.length_squared() <= 1.0e-7 {
                    if t.support.supporting_block.is_none()
                        && t.clear_sweep(world, wanted, border, Some(air))
                    {
                        t.begin_tick();
                        t.advance_in_air(t.velocity, false, |_| Some(speed));
                        return;
                    }
                    if floors.supports(t, world, collision, facts, wanted, border) {
                        t.begin_tick();
                        t.slide(world, t.velocity, blocks, context);
                        return;
                    }
                }
                let _ = t.tick(
                    world,
                    collision,
                    assets,
                    facts,
                    fluids,
                    context,
                    border,
                    Some(blocks),
                );
            };
            if !horizon_client::par::can_share_frame() {
                let mut finish = finish;
                let mut air = None;
                let mut floors = FlatFloors::default();
                tnts.retain_mut(|t| {
                    advance(t, &mut air, &mut floors);
                    finish(t)
                });
                return;
            }
            let mut removals = Vec::new();
            let chunks: Vec<_> = tnts.chunks_mut(1024).map(std::sync::Mutex::new).collect();
            horizon_client::par::extend_frame(&chunks, true, &mut removals, |part, out| {
                let mut air = None;
                let mut floors = FlatFloors::default();
                let mut any = false;
                for chunk in part {
                    let mut rows = chunk
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    for t in rows.by_ref() {
                        advance(t, &mut air, &mut floors);
                        any |= t.fuse <= 0;
                    }
                }
                out.push(any);
            });
            drop(chunks);
            if removals.contains(&true) {
                tnts.retain(finish);
            }
        } else {
            let mut finish = finish;
            tnts.retain_mut(|t| {
                let _ = t.tick(
                    world, collision, assets, facts, fluids, context, border, blocks,
                );
                finish(t)
            });
        }
    }

    fn begin_tick(&mut self) {
        self.ticks += 1;
        self.previous = self.position;
        self.velocity.y -= self.get_gravity();
    }

    /// A finite, uncut step always passes move_applies. Without ground
    /// contact check_support clears its two support fields and never queries
    /// the level. An expired charge keeps the old water bit until removal.
    fn advance_in_air(
        &mut self,
        delta: Vec3,
        server: bool,
        speed: impl FnOnce(&Self) -> Option<f32>,
    ) {
        self.position = Vec3::new(
            self.position.x + delta.x,
            self.position.y + delta.y,
            self.position.z + delta.z,
        );
        if delta.y != 0.0 || server {
            self.support.on_ground_no_blocks = false;
            self.support.supporting_block = None;
        }
        let _ = self.check_fall_damage(delta.y);
        if let Some(factor) = speed(self) {
            self.velocity = horizon_world::entity_move::scale_by_block_speed(self.velocity, factor);
        }
        self.velocity = horizon_client::entity_rules::scale_air_drag(self.velocity);
        self.fuse -= 1;
        if self.fuse > 0 {
            self.in_water = false;
        }
    }

    pub fn tick(
        &mut self,
        world: &horizon_client::world::World,
        collision: &horizon_world::block_collision::BlockCollisionRegistry<'_>,
        assets: &horizon_client::assets::Assets,
        facts: &horizon_client::blocks::BlockFacts,
        fluids: &horizon_client::motion::FluidResources,
        context: &horizon_world::native_load_context::LoopContext,
        border: Option<&horizon_core::geometry::border::BorderGeometry>,
        blocks: Option<&horizon_world::movement_properties::BoundMovementProperties>,
    ) -> Result<Vec<BlockPos>> {
        self.tick_among(
            world,
            collision,
            assets,
            facts,
            fluids,
            context,
            border,
            blocks,
            &[],
        )
        .map(|(tops, _)| tops)
    }
    /// [`Self::tick`], its move also stopped by `entities`: the boxes of the
    /// entities that `canBeCollidedWith` it (`EntityGetter.getEntityCollisions`).
    /// Also gives the fall it landed with, if it landed after one.
    pub fn tick_among(
        &mut self,
        world: &horizon_client::world::World,
        collision: &horizon_world::block_collision::BlockCollisionRegistry<'_>,
        assets: &horizon_client::assets::Assets,
        facts: &horizon_client::blocks::BlockFacts,
        fluids: &horizon_client::motion::FluidResources,
        context: &horizon_world::native_load_context::LoopContext,
        border: Option<&horizon_core::geometry::border::BorderGeometry>,
        blocks: Option<&horizon_world::movement_properties::BoundMovementProperties>,
        entities: &[Aabb],
    ) -> Result<(Vec<BlockPos>, Option<f64>)> {
        self.tick_with_contacts(
            world, collision, assets, facts, fluids, context, border, blocks, entities, None,
        )
        .map(|step| (step.tops, step.landed))
    }

    /// [`Self::tick_among`] with the sweep result for the caller's particle pass.
    pub fn tick_with_contacts(
        &mut self,
        world: &horizon_client::world::World,
        collision: &horizon_world::block_collision::BlockCollisionRegistry<'_>,
        assets: &horizon_client::assets::Assets,
        facts: &horizon_client::blocks::BlockFacts,
        fluids: &horizon_client::motion::FluidResources,
        context: &horizon_world::native_load_context::LoopContext,
        border: Option<&horizon_core::geometry::border::BorderGeometry>,
        blocks: Option<&horizon_world::movement_properties::BoundMovementProperties>,
        entities: &[Aabb],
        floors: Option<&mut FlatFloors>,
    ) -> Result<TntStep> {
        self.begin_tick();
        let wanted = self.velocity;
        // The TNT's Entity.move goes through the move gate (arismoko/horizon#2414), armed
        // before the stuck multiplier of the move itself; PR 1a records the
        // movement unchanged.
        let mut gate = horizon_client::move_gate::armed(
            context,
            self.id,
            "minecraft:tnt",
            horizon_world::entity_move::MoverType::SelfMovement,
            wanted,
        );
        let mut wanted = gate.delta();
        if let Some(multiplier) = self.take_stuck() {
            wanted = wanted.multiply(multiplier);
        }
        // Try this after the movement hook and stuck multiplier. A nonempty
        // obstacle set, contact or uncertain palette takes the ordinary path.
        let plain_sweep = !gate.skipped()
            && entities.is_empty()
            && !collision.may_collide(world.air)
            && fluids.fluid(world.air).kind() == horizon_world::fluid::FluidKind::Empty;
        if plain_sweep && self.clear_sweep(world, wanted, border, None) {
            self.advance_in_air(
                wanted,
                context.side() == horizon_world::native_load_context::LoopSide::Server,
                |t| {
                    blocks.map(|blocks| {
                        if t.support.supporting_block.is_none() {
                            // MOVEMENT_SUPPORT_OFFSET reaches only 0.500001 below
                            // the feet. The swept volume includes 1.01 blocks.
                            if !mod_api::__private::has_scoped_hook(
                                mod_api::HookId::BlockSpeedFactor,
                            ) && !mod_api::__private::listened(mod_api::HookId::BlockSpeedFactor)
                            {
                                // The supporting cell and the cell below it are both air.
                                // With no overrides they return the same speed, even if air
                                // has a custom movement coefficient.
                                blocks
                                    .get(world.air)
                                    .map_or(1.0, |s| s.coefficients.speed_factor)
                            } else {
                                horizon_client::motion::air_speed_factor_at(
                                    world, blocks, context, t.position,
                                )
                            }
                        } else {
                            horizon_client::motion::block_speed_factor_at(
                                world,
                                blocks,
                                context,
                                t.position,
                                t.support.supporting_block,
                            )
                        }
                    })
                },
            );
            return Ok(TntStep {
                tops: Vec::new(),
                landed: None,
                swept_air: true,
            });
        }
        if plain_sweep
            && let (Some(floors), Some(blocks)) = (floors, blocks)
            && floors.supports(self, world, collision, facts, wanted, border)
        {
            return Ok(TntStep {
                tops: Vec::new(),
                landed: self.slide(world, wanted, blocks, context),
                swept_air: false,
            });
        }
        let clipped = if plain_sweep {
            self.strip_move(world, collision, wanted, border)
        } else {
            None
        };
        let scene = SceneCollisions {
            world,
            binding: collision,
            subject: Some(self.powder_snow_subject(context)),
        };
        // Entity.collide: the world border's walls and the entities that
        // `canBeCollidedWith` it (a boat, a shulker) stop it too.
        let border = border.map(|b| (b, [self.position.x, self.position.z]));
        let mut collisions = horizon_client::collisions::EntityCollisions {
            blocks: scene,
            entities,
            border,
        };
        let moved = clipped.unwrap_or_else(|| {
            horizon_client::move_gate::entities_resolve_with_context(
                &mut gate,
                &mut collisions,
                self.bounds(),
                wanted,
                0.0,
                self.on_ground,
                self.collision_context(),
            )
            .unwrap_or(Vec3::ZERO)
        });
        let from = self.position;
        let recorded = !gate.skipped() && horizon_client::entities::move_applies(wanted, moved);
        if recorded {
            self.position = Vec3::new(
                self.position.x + moved.x,
                self.position.y + moved.y,
                self.position.z + moved.z,
            );
        }
        if !gate.skipped()
            && (wanted.y != 0.0
                || context.side() == horizon_world::native_load_context::LoopSide::Server)
        {
            self.on_ground = wanted.y < 0.0 && moved.y != wanted.y;
            if self.on_ground
                && plain_sweep
                && let Some(pos) = self.center_support(world, collision)
            {
                self.support.supporting_block = Some(pos);
                self.support.on_ground_no_blocks = false;
            } else {
                horizon_client::entities::check_body_support(
                    &mut collisions.blocks,
                    self.position,
                    self.bounds(),
                    self.on_ground,
                    Some(moved),
                    Some(self.collision_context()),
                    &mut self.support,
                );
            }
        }
        let landed = if gate.skipped() {
            None
        } else {
            self.check_fall_damage(moved.y)
        };
        if moved.x != wanted.x {
            self.velocity.x = 0.0;
        }
        if moved.z != wanted.z {
            self.velocity.z = 0.0;
        }
        if moved.y != wanted.y {
            // Entity.restituteMovementAfterCollisions: slime bounces it.
            let p = horizon_client::entities::body_on_pos(
                world,
                facts,
                blocks,
                self.position,
                self.support.supporting_block,
                0.2,
            );
            let below = world.block(p.x, p.y, p.z);
            // Restitution reads the velocity, at rest after a stuck move.
            self.velocity.y = horizon_client::entities::vertical_collision_velocity(
                self.velocity.y,
                moved.y,
                0.04,
                wanted.y < 0.0,
                &*facts.get(below).name == "minecraft:slime_block",
            );
        }
        // Entity.move's last step: soul sand and honey slow the TNT's
        // horizontal speed. `blocks` is None only for the isolated unit tests.
        if let Some(blocks) = blocks {
            self.apply_speed(world, blocks, context);
        }
        let tops = self.apply_effects_from_blocks(
            world,
            assets,
            facts,
            collision,
            from,
            recorded.then_some(wanted),
            blocks,
        );
        self.drag_and_burn();
        if self.fuse > 0 {
            // PrimedTnt updates immersion after moving and decrementing its
            // fuse; water forgets the fall.
            // `Entity::push_by_fluid` for primed TNT (pushed by fluid, eye at
            // `eyeHeight(0.15F)`); that trait stays in horizon-client.
            let (bounds, at, eye) = (
                self.bounds(),
                self.position,
                self.position.y + f64::from(0.15_f32),
            );
            let (water, _, _) = horizon_client::entities::update_entity_fluids(
                bounds,
                at,
                eye,
                &mut self.velocity,
                world,
                fluids,
                context,
            );
            self.in_water = water > 0.0;
            if self.in_water {
                self.fall_distance = 0.0;
            }
        }
        Ok(TntStep {
            tops,
            landed,
            swept_air: false,
        })
    }

    fn apply_speed(
        &mut self,
        world: &horizon_client::world::World,
        blocks: &horizon_world::movement_properties::BoundMovementProperties,
        context: &horizon_world::native_load_context::LoopContext,
    ) {
        let factor = horizon_client::motion::block_speed_factor_at(
            world,
            blocks,
            context,
            self.position,
            self.support.supporting_block,
        );
        self.velocity = horizon_world::entity_move::scale_by_block_speed(self.velocity, factor);
    }

    fn drag_and_burn(&mut self) {
        // Entity.scale(getAirDrag()): 0.98F, widened before it scales motion.
        self.velocity = horizon_client::entity_rules::scale_air_drag(self.velocity);
        if self.on_ground {
            self.velocity = Vec3::new(
                self.velocity.x * 0.7,
                self.velocity.y * -0.5,
                self.velocity.z * 0.7,
            );
        }
        self.fuse -= 1;
    }
}
impl horizon_client::join_seq::Joined for PrimedTnt {
    #[inline]
    fn join_seq(&self) -> horizon_client::join_seq::JoinSeq {
        self.join
    }
    fn set_join_seq(&mut self, seq: horizon_client::join_seq::JoinSeq) {
        self.join = seq;
    }
    /// Primed TNT is found by box through its list's cell grid (`join_seq/grid.rs`).
    #[inline]
    fn grid_point(&self) -> Option<[f64; 3]> {
        Some([self.position.x, self.position.y, self.position.z])
    }
}
horizon_mod_runtime::impl_attachment_lifetime!(PrimedTnt);
impl EntityRules for PrimedTnt {
    fn is_no_gravity(&self) -> bool {
        self.no_gravity
    }
    /// `PrimedTnt.getDefaultGravity`.
    fn get_default_gravity(&self) -> f64 {
        0.04
    }
}
