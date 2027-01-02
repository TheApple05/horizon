//! Optional Riverlight geometry. All state belongs to the loaded pack and all
//! vertices belong to the worker's section. No registration, networking,
//! collision, block updates or save data are involved.
pub(crate) mod blades;
mod cover;
mod grove;
mod sediment;
mod surface;
#[cfg(test)]
mod tests;

use super::{
    BlockStateId, Chunk, Mesher, OPAQUE_LAYER, Padded, QuadLook, SectionMesh, TerrainVertex,
    TileLayer, lighting, pi,
};
use crate::{resource_source::ResourceRoot, sprites::Sprites};
use glam::{IVec3, Vec3};
use horizon_world::registry::BlockRegistry;
pub(super) use sediment::Sediment;
use surface::{mix, seed};

#[derive(serde::Deserialize)]
#[serde(default)]
struct Settings {
    landforms: bool,
    grove: bool,
    understorey: bool,
    blades: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            landforms: true,
            grove: true,
            understorey: true,
            blades: true,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Fixed,
    Open,
    Water,
    Rock,
    Soil,
    Meadow,
    Sand,
    Leaves(grove::Species),
    Herb {
        upper: bool,
        joint: bool,
    },
    Aquatic {
        upper: bool,
    },
    Stem {
        bark: u16,
        end: u16,
        species: grove::Species,
    },
    OakLimb {
        bark: u16,
        end: u16,
    },
}

impl Kind {
    fn source_water(self) -> bool {
        matches!(self, Self::Water | Self::Aquatic { .. })
    }

    fn ground(self) -> bool {
        matches!(self, Self::Rock | Self::Soil | Self::Meadow | Self::Sand)
    }
}

/// Coordinates and appearance of the block just baked by the base mesher.
pub(super) struct BakedBlock {
    pub cell: [i32; 3],
    pub world: [i32; 3],
    pub id: u32,
    pub distant: bool,
    pub tint: Option<u32>,
}

pub(crate) struct Landscape {
    settings: Settings,
    kinds: Box<[Kind]>,
    blade: Option<u16>,
    grass: Option<u16>,
    fern: Option<u16>,
    plants: [Option<u16>; cover::PLANTS.len()],
    stones: [Option<u16>; 9],
    birch_lower: Option<u16>,
    birch_aged: Option<u16>,
    oak_lower: Option<u16>,
    oak_limb: Option<u16>,
    sprigs: grove::Sprigs,
    meadow_cards: Box<[u16]>,
}

impl Landscape {
    pub(crate) fn landforms(&self) -> bool {
        self.settings.landforms
    }

    pub(crate) fn load(
        root: &ResourceRoot,
        registry: &BlockRegistry,
        sprites: &mut Sprites,
    ) -> Option<Self> {
        const MARKER: &str = "assets/riverlight/geometry.json";
        if !root.source().contains(MARKER) {
            return None;
        }
        let Some(settings) = root
            .source()
            .read_limited(MARKER, 4096)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Settings>(&bytes).ok())
        else {
            log::warn!("Riverlight: invalid or oversized geometry.json");
            return None;
        };
        if !settings.landforms && !settings.grove {
            return None;
        }
        let mut layer = |name: &str| {
            let id = if sprites.layers.contains_key(name) {
                sprites.try_insert(name)
            } else {
                sprites.try_insert_limited(name, 4 << 20)
            };
            id.ok().and_then(|id| u16::try_from(id).ok())
        };
        let mut kinds = vec![Kind::Fixed; registry.len()];
        for (id, kind) in kinds.iter_mut().enumerate() {
            let Some(s) = registry.state(BlockStateId(id as u32)) else {
                continue;
            };
            let Some(name) = s.name.strip_prefix("minecraft:") else {
                continue;
            };
            let property = |key: &str| s.properties.get(key).map(String::as_str);
            *kind = match name {
                "air" | "cave_air" | "void_air" => Kind::Open,
                "water" if property("level") == Some("0") => Kind::Water,
                // Only these two aquatic plants join the bed. Flowing water
                // and waterlogged structures must still pin the lattice.
                "seagrass" | "tall_seagrass" => Kind::Aquatic {
                    upper: property("half") == Some("upper"),
                },
                "grass_block" | "moss_block" => Kind::Meadow,
                "dirt" | "coarse_dirt" | "rooted_dirt" | "podzol" | "mud" | "mycelium" => {
                    Kind::Soil
                }
                "sand" | "red_sand" | "gravel" | "clay" => Kind::Sand,
                "short_grass" | "tall_grass" | "fern" | "large_fern" | "bush"
                | "short_dry_grass" | "tall_dry_grass" | "firefly_bush" | "wildflowers"
                | "pink_petals" | "leaf_litter" | "red_mushroom" | "brown_mushroom" | "poppy"
                | "dandelion" | "cornflower" | "oxeye_daisy" | "peony" | "rose_bush"
                | "sunflower" | "lilac" | "sweet_berry_bush" | "sugar_cane" => Kind::Herb {
                    upper: property("half") == Some("upper"),
                    joint: name == "sugar_cane" || property("half") == Some("lower"),
                },
                "stone" | "andesite" | "diorite" | "granite" | "tuff" | "deepslate"
                | "sandstone" => Kind::Rock,
                _ if settings.grove
                    && name.ends_with("_leaves")
                    && property("persistent") == Some("false")
                    && property("waterlogged") != Some("true") =>
                {
                    Kind::Leaves(grove::Species::from_name(name))
                }
                "oak_log" | "birch_log" | "spruce_log" | "acacia_log" | "jungle_log"
                | "dark_oak_log" | "cherry_log" | "pale_oak_log"
                    if settings.grove && (property("axis") == Some("y") || name == "oak_log") =>
                {
                    let base = format!("minecraft:block/{name}");
                    match (layer(&base), layer(&format!("{base}_top"))) {
                        (Some(bark), Some(end)) if property("axis") != Some("y") => {
                            Kind::OakLimb { bark, end }
                        }
                        (Some(bark), Some(end)) => Kind::Stem {
                            bark,
                            end,
                            species: grove::Species::from_name(name),
                        },
                        _ => Kind::Fixed,
                    }
                }
                _ => Kind::Fixed,
            };
        }
        let gravel = layer("minecraft:block/gravel");
        let stones = std::array::from_fn(|i| {
            let rock = ["quartz", "slate", "chert"][i % 3];
            let finish = ["", "_wet", "_bed"][i / 3];
            layer(&format!("minecraft:block/rl_cobble_{rock}{finish}")).or(gravel)
        });
        let plants = cover::PLANTS.map(|(name, _, _)| layer(&format!("minecraft:block/rl_{name}")));
        let mut result = Self {
            blade: layer("riverlight:block/blade"),
            grass: layer("minecraft:block/short_grass"),
            fern: layer("minecraft:block/fern"),
            plants,
            stones,
            birch_lower: layer("minecraft:block/ms_birch_lower"),
            birch_aged: layer("minecraft:block/ms_birch_aged"),
            oak_lower: layer("minecraft:block/ms_oak_lower"),
            oak_limb: layer("minecraft:block/ms_oak_limb"),
            sprigs: grove::Sprigs::load(&mut layer, settings.grove),
            meadow_cards: Box::default(),
            settings,
            kinds: kinds.into_boxed_slice(),
        };
        let mut cards = sprites
            .layers
            .iter()
            .filter_map(|(name, &id)| {
                let id = u16::try_from(id).ok()?;
                (name.starts_with("minecraft:block/ms_tuft_")
                    || name.starts_with("minecraft:block/rl_"))
                .then_some(id)
            })
            .collect::<Vec<_>>();
        cards.sort_unstable();
        cards.dedup();
        result.meadow_cards = cards.into_boxed_slice();
        Some(result)
    }

    pub(super) fn needs_grass_tint(&self, id: u32) -> bool {
        self.settings.landforms && self.settings.blades && self.kinds[id as usize] == Kind::Meadow
    }

    fn kind(&self, pad: &Padded, p: IVec3) -> Kind {
        self.kinds[pad.blocks[pi(p.x, p.y, p.z)] as usize]
    }

    // Walls, structural blocks, snow and moving fluids pin every corner
    // they touch. In particular waterlogged blocks never get turned into land.
    fn stencil(&self, pad: &Padded, corner: IVec3) -> Option<(u8, u8)> {
        let mut solid = 0;
        let mut water = 0;
        for i in 0..8 {
            let p = corner - IVec3::ONE + IVec3::new(i & 1, (i >> 2) & 1, (i >> 1) & 1);
            match self.kind(pad, p) {
                Kind::Open | Kind::Herb { .. } => {}
                k if k.source_water() => water |= 1 << i,
                k if k.ground() => solid |= 1 << i,
                _ => return None,
            }
        }
        Some((solid, water))
    }

    // Extend only source-water top vertices underneath rounded banks. Both
    // sides of a double-sided sheet share the exact same new corner.
    pub(super) fn water(&self, pad: &Padded, pos: [i32; 3], vertices: &mut [TerrainVertex]) {
        let cell = IVec3::from_array(pos);
        if !self.landforms() || !self.kind(pad, cell).source_water() {
            return;
        }
        let mut shifts = [None; 4];
        for v in vertices {
            let p = Vec3::from_array(v.pos);
            let rel = p - cell.as_vec3();
            if rel.y <= 0.5 || rel.y >= 1.0 || rel.x.fract() != 0.0 || rel.z.fract() != 0.0 {
                continue;
            }
            let index = rel.x as usize + 2 * rel.z as usize;
            let delta = shifts[index].get_or_insert_with(|| {
                let node = cell + IVec3::new(rel.x as i32, 1, rel.z as i32);
                match self.stencil(pad, node) {
                    Some((mask, water)) if ((mask & 15) | water) == 15 && mask & 15 != 0 => {
                        surface::edge_extension(mask)
                    }
                    _ => Vec3::ZERO,
                }
            });
            v.pos = (p + *delta).to_array();
        }
    }

    pub(super) fn shape(
        &self,
        mesher: &Mesher<'_>,
        pad: &Padded,
        sediment: &mut Sediment<'_>,
        out: &mut SectionMesh,
        start: [usize; 2],
        block: BakedBlock,
    ) {
        let BakedBlock {
            cell,
            world,
            id,
            distant,
            tint,
        } = block;
        let kind = self.kinds[id as usize];
        if kind == Kind::Fixed || out.solid.len() == start[0] && out.translucent.len() == start[1] {
            return;
        }
        let site = Site {
            landscape: self,
            pad,
            cell: IVec3::from_array(cell),
            origin: IVec3::from_array(world),
            random: seed(world),
            mesher,
        };
        match kind {
            Kind::Herb {
                upper: false,
                joint,
            } if self.landforms() => {
                site.anchor(out, start, cover::Anchor::Dry { joint }, sediment)
            }
            Kind::Aquatic { upper } if self.landforms() => {
                site.anchor(out, start, cover::Anchor::Wet { upper }, sediment)
            }
            Kind::Leaves(_) => site.crown(out, start, distant, tint, &mut sediment.forest),
            Kind::Stem { .. } | Kind::OakLimb { .. } => {
                site.wood(out, start, kind, distant, &mut sediment.forest)
            }
            k if k.ground() && self.landforms() => {
                let mut offsets = [None; 8];
                let mut top = None;
                let mut shoulders = [None; 4];
                let sample_sides = k == Kind::Meadow && self.settings.blades && !distant;
                for group in [&mut out.solid[start[0]..], &mut out.translucent[start[1]..]] {
                    for quad in group.as_chunks_mut::<4>().0 {
                        let mut up = true;
                        let mut corners = 0u8;
                        for v in &mut *quad {
                            let p = Vec3::from_array(v.pos);
                            let d = p - site.cell.as_vec3();
                            if !d.to_array().iter().all(|c| *c == 0.0 || *c == 1.0) {
                                up = false;
                                continue;
                            }
                            up &= d.y == 1.0;
                            let slot = (d.x + 2.0 * d.z + 4.0 * d.y) as usize;
                            corners |= 1 << slot;
                            let delta = offsets[slot]
                                .get_or_insert_with(|| site.displacement(d.as_ivec3(), sediment));
                            v.pos = (p + *delta).to_array();
                        }
                        if up && top.is_none() {
                            let vertices: [Vec3; 4] =
                                std::array::from_fn(|i| Vec3::from_array(quad[i].pos));
                            let original = vertices.map(|p| p.round());
                            top = Some((vertices, original));
                        } else if sample_sides {
                            // One host per full side even with an overlay.
                            // The original corner order retains its diagonal.
                            let side = match corners {
                                0x55 => 0,
                                0xaa => 1,
                                0x33 => 2,
                                0xcc => 3,
                                _ => continue,
                            };
                            shoulders[side].get_or_insert_with(|| {
                                std::array::from_fn(|i| Vec3::from_array(quad[i].pos))
                            });
                        }
                    }
                }
                if let Some((vertices, original)) = top {
                    if k == Kind::Meadow {
                        site.seat_cards(out, start, original, vertices);
                    }
                    if !distant
                        && matches!(
                            site.at(IVec3::Y),
                            Kind::Open | Kind::Water | Kind::Aquatic { .. } | Kind::Herb { .. }
                        )
                    {
                        site.cover(out, vertices, kind, tint.unwrap_or(0x87ae58), &shoulders);
                    }
                }
            }
            _ => {}
        }
    }
}

struct Site<'a> {
    landscape: &'a Landscape,
    pad: &'a Padded,
    cell: IVec3,
    origin: IVec3,
    random: u32,
    mesher: &'a Mesher<'a>,
}

const UV: [[f32; 2]; 4] = [[0., 1.], [1., 1.], [1., 0.], [0., 0.]];

impl Site<'_> {
    fn displacement(&self, offset: IVec3, sediment: &mut Sediment<'_>) -> Vec3 {
        let local = self.cell + offset;
        let Some((mask, water)) = self.landscape.stencil(self.pad, local) else {
            return Vec3::ZERO;
        };
        let world = self.origin + offset;
        let mut delta = surface::corner(mask, water, seed(world.to_array()));
        if water == 0 && surface::directional(mask) {
            return surface::contour(
                mask,
                world.to_array(),
                self.exposure(offset, mask) > 0,
                delta,
            );
        }
        if mask | water == 255 && water & 0xf0 != 0 {
            let p = IVec3::new(local.x, world.y, local.z);
            if let Some(y) = sediment.fit(&self.landscape.kinds, p, mask, delta) {
                delta.y = y;
            }
        }
        delta
    }

    fn at(&self, offset: IVec3) -> Kind {
        self.landscape.kind(self.pad, self.cell + offset)
    }

    fn light(&self, offset: IVec3) -> u16 {
        let p = self.cell + offset;
        let light = self.pad.light[pi(p.x, p.y, p.z)] as u16;
        (light & 0xf0) | (light & 15) << 12
    }

    fn quad(&self, out: &mut SectionMesh, positions: [Vec3; 4], uv: [[f32; 2]; 4], paint: Paint) {
        let [a, b, c, _] = positions;
        let n = (b - a).cross(c - a);
        let axis = n.abs().max_position();
        let face = [4, 0, 2][axis] + u32::from(n[axis] > 0.);
        let look = if self.mesher.looks {
            QuadLook::new(paint.tint, 1.0, face, [1.0; 4])
        } else {
            QuadLook::default()
        };
        let tile = TileLayer::Layer {
            layer: paint.layer,
            opaque: paint.opaque,
            translucent: false,
        };
        let color = lighting::tinted(255, paint.tint);
        let v = std::array::from_fn(|i| {
            TerrainVertex::new(positions[i].to_array(), uv[i], 0, color, paint.light)
        });
        self.mesher
            .quad(out, false, tile, v, Some(paint.tint), look);
    }

    fn sheet(&self, out: &mut SectionMesh, positions: [Vec3; 4], paint: Paint) {
        self.sheet_uv(out, positions, UV, paint);
    }

    fn sheet_uv(
        &self,
        out: &mut SectionMesh,
        positions: [Vec3; 4],
        uv: [[f32; 2]; 4],
        paint: Paint,
    ) {
        self.quad(out, positions, uv, paint);
        let flip = [0, 3, 2, 1];
        self.quad(out, flip.map(|i| positions[i]), flip.map(|i| uv[i]), paint);
    }
}

#[derive(Clone, Copy)]
struct Paint {
    layer: u16,
    light: u16,
    tint: u32,
    opaque: bool,
}
