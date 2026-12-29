//! Falling blocks, just-landed blocks and TNT share model vertices. A block
//! with one light value needs 16 bytes. Moving blocks can still carry six
//! separate lights in 28 bytes. Each run stays in entity submission order.

use super::{
    EntityPipelineOptions, PreparedModelDraw, PreparedModelInstance, entity_pipeline_factory,
    entity_shader, frame_targets,
};
use crate::{mesher::Vertex, render_slots};
use bytemuck::Zeroable;

/// [`PreparedModelDraw::generation`] of a run of blocks; its `slot` numbers the run.
const RUN: u64 = u64::MAX;
/// The models one frame can hold: a 49,152-byte uniform, more than the 16,384 bytes Vulkan
/// promises, so [`BlockInstances::usable`] asks the device.
const MESHES: usize = 64;
/// A full cube's: six faces.
const VERTICES: usize = 24;
const MESH_BYTES: u64 = (MESHES * VERTICES * std::mem::size_of::<Corner>()) as u64;

/// A [`Vertex`] as the shader reads it: position, uv, colour, normal, and overlay.
type Corner = [u32; 8];

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Model {
    Block(u64),
    Tnt { scale: u32, flash: bool },
}

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, Zeroable)]
struct Instance {
    origin: [f32; 3],
    mesh: u32,
    /// Each face's [`Vertex::light`], in the mesh's face order.
    lights: [u16; 6],
}

/// Offsets here count 32-bit words. Runs in one buffer can have different strides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Run {
    first: u32,
    count: u32,
    uniform: bool,
}

/// The frame's blocks to draw as instances. The game fills it and the renderer takes it; both
/// keep their room from frame to frame.
#[derive(Default)]
#[cfg_attr(feature = "test-support", derive(PartialEq, Eq))]
pub struct BlockInstances {
    meshes: Vec<Corner>,
    /// Each model asked for this frame, by the caller's key; None when it can't be one.
    keys: crate::fast_hash::FxHashMap<Model, Option<u32>>,
    instances: Vec<u32>,
    runs: Vec<Run>,
}

impl BlockInstances {
    /// Whether a device of `limits` can bind the frame's models, and no mod reads the entity
    /// stream the blocks then stay out of (its spans, or `world_drawn`'s entities).
    pub fn usable(limits: &wgpu::Limits) -> bool {
        limits.max_uniform_buffer_binding_size >= MESH_BYTES
            && !render_slots::needs().entity_spans
            && !render_slots::world_drawn_hooked()
    }

    pub fn clear(&mut self) {
        self.meshes.clear();
        self.keys.clear();
        self.instances.clear();
        self.runs.clear();
    }

    /// The frame's mesh of the model `key` names, made by `model` the first time: its vertices at
    /// the origin, tinted. None when it is not six plain faces or the frame holds no more models.
    pub fn mesh(&mut self, key: u64, model: impl FnOnce() -> Option<Vec<Vertex>>) -> Option<u32> {
        self.register(Model::Block(key), 0, model)
    }

    /// TNT shares the exact same cube whenever both the interpolated
    /// scale and white overlay match. Lights and positions stay per instance.
    pub fn tnt_mesh(
        &mut self,
        scale: f32,
        flash: bool,
        model: impl FnOnce() -> Vec<Vertex>,
    ) -> Option<u32> {
        let key = Model::Tnt {
            scale: scale.to_bits(),
            flash,
        };
        self.register(key, if flash { 5 } else { 0 }, || Some(model()))
    }

    fn register(
        &mut self,
        key: Model,
        overlay: u32,
        model: impl FnOnce() -> Option<Vec<Vertex>>,
    ) -> Option<u32> {
        let meshes = &mut self.meshes;
        *self.keys.entry(key).or_insert_with(|| {
            let index = meshes.len() / VERTICES;
            let vertices = model().filter(|v| {
                index < MESHES
                    && v.len() == VERTICES
                    && v.iter()
                        .all(|v| v.layer == overlay && v.glint_uv == [0.0; 2])
            })?;
            meshes.extend(vertices.iter().map(|v| {
                let [x, y, z] = v.pos.map(f32::to_bits);
                let [u, w] = v.uv.map(f32::to_bits);
                let normal = u32::from_le_bytes(v.normal.map(|n| n as u8));
                [x, y, z, u, w, v.color, normal, v.layer]
            }));
            Some(index as u32)
        })
    }

    /// Adds a block with `mesh`'s model at `origin`, each face lit as [`Vertex::light`], after
    /// the `cpu_vertices` of the entity stream written so far.
    pub fn push(
        &mut self,
        draws: &mut Vec<PreparedModelDraw>,
        cpu_vertices: u32,
        mesh: u32,
        origin: [f32; 3],
        lights: [u16; 6],
    ) {
        let instance = Instance {
            origin,
            mesh,
            lights,
        };
        self.append(
            draws,
            cpu_vertices,
            bytemuck::cast_slice(std::slice::from_ref(&instance)),
            false,
        );
    }

    /// TNT and falling blocks use one light for all six faces. Keep the
    /// actual 16 bits including any sub-level values, and all position bits.
    #[inline]
    pub fn push_uniform(
        &mut self,
        draws: &mut Vec<PreparedModelDraw>,
        cpu_vertices: u32,
        mesh: u32,
        origin: [f32; 3],
        light: u16,
    ) {
        self.append(
            draws,
            cpu_vertices,
            &Self::uniform_words(mesh, origin, light),
            true,
        );
    }

    #[inline]
    fn uniform_words(mesh: u32, origin: [f32; 3], light: u16) -> [u32; 4] {
        debug_assert!(mesh < MESHES as u32);
        let [x, y, z] = origin.map(f32::to_bits);
        [x, y, z, mesh | (u32::from(light) << 16)]
    }

    /// Append consecutive uniform blocks at one point in the entity stream.
    /// An empty iterator must leave the preceding draw alone.
    #[inline]
    pub fn extend_uniform(
        &mut self,
        draws: &mut Vec<PreparedModelDraw>,
        cpu_vertices: u32,
        blocks: impl Iterator<Item = (u32, [f32; 3], u16)>,
    ) {
        let first = self.instances.len();
        for (mesh, origin, light) in blocks {
            self.instances
                .extend_from_slice(&Self::uniform_words(mesh, origin, light));
        }
        let count = (self.instances.len() - first) / 4;
        if count != 0 {
            self.finish_run(
                draws,
                cpu_vertices,
                Run {
                    first: first as u32,
                    count: count as u32,
                    uniform: true,
                },
                4,
            );
        }
    }

    #[inline]
    fn append(
        &mut self,
        draws: &mut Vec<PreparedModelDraw>,
        cpu_vertices: u32,
        words: &[u32],
        uniform: bool,
    ) {
        let first = self.instances.len() as u32;
        self.instances.extend_from_slice(words);
        self.finish_run(
            draws,
            cpu_vertices,
            Run {
                first,
                count: 1,
                uniform,
            },
            words.len() as u32,
        );
    }

    #[inline]
    fn finish_run(
        &mut self,
        draws: &mut Vec<PreparedModelDraw>,
        cpu_vertices: u32,
        next: Run,
        width: u32,
    ) {
        if let Some(draw) = draws.last()
            && draw.generation == RUN
            && draw.cpu_vertices == cpu_vertices
            && let Some(run) = self.runs.get_mut(draw.slot as usize)
            && run.uniform == next.uniform
            && run.first + run.count * width == next.first
        {
            run.count += next.count;
            return;
        }
        draws.push(PreparedModelDraw {
            cpu_vertices,
            generation: RUN,
            slot: self.runs.len() as u32,
            instance: PreparedModelInstance::zeroed(),
        });
        self.runs.push(next);
    }

    pub fn is_empty(&self) -> bool {
        self.instances.is_empty()
    }
}

struct Pipelines {
    pipeline: wgpu::RenderPipeline,
    /// The same through `fs_entity_clipped`, for a world view with a clip plane.
    clipped: wgpu::RenderPipeline,
}

/// The pipelines and buffers of [`BlockInstances`], made when a frame first has some.
pub(super) struct BlockDraws {
    faces: Pipelines,
    uniform: Pipelines,
    meshes: wgpu::Buffer,
    group: wgpu::BindGroup,
    instances: wgpu::Buffer,
    runs: Vec<Run>,
}

impl BlockDraws {
    pub(super) fn new(
        device: &wgpu::Device,
        reuse: &super::reuse::Reuse,
        bindings: &wgpu::BindGroupLayout,
        format: wgpu::TextureFormat,
        linear: bool,
    ) -> Self {
        let mesh_bindings = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Block instance meshes"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let meshes = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Block instance meshes"),
            size: MESH_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Block instance meshes"),
            layout: &mesh_bindings,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: meshes.as_entire_binding(),
            }],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Block instances"),
            source: wgpu::ShaderSource::Wgsl(
                (entity_shader() + include_str!("../block_instance.wgsl")).into(),
            ),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Block instances"),
            bind_group_layouts: &[Some(bindings), Some(&mesh_bindings)],
            immediate_size: 0,
        });
        let kept = reuse.on(device);
        let pair = |vertex: &str, array_stride: u64, attributes: &[wgpu::VertexAttribute]| {
            let buffers = [Some(wgpu::VertexBufferLayout {
                array_stride,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes,
            })];
            let factory =
                entity_pipeline_factory(&kept, &layout, &layout, &shader, &buffers, format, linear);
            // gfx.rs's `entity_pipeline`, and the world views' clipped one.
            let make = |label, constant, fragment| {
                factory(EntityPipelineOptions {
                    label,
                    cull_mode: None,
                    depth_write: true,
                    compare: wgpu::CompareFunction::GreaterEqual,
                    bias: wgpu::DepthBiasState {
                        constant,
                        slope_scale: 0.0,
                        clamp: 0.0,
                    },
                    blend: wgpu::BlendState::ALPHA_BLENDING,
                    clouds: false,
                    vertex,
                    fragment,
                    write_mask: wgpu::ColorWrites::ALL,
                })
            };
            Pipelines {
                pipeline: make("Block instances", 128, "fs_entity"),
                clipped: make(
                    "Block instances (clipped world view)",
                    0,
                    "fs_entity_clipped",
                ),
            }
        };
        Self {
            faces: pair(
                "vs_block_instance",
                std::mem::size_of::<Instance>() as u64,
                &wgpu::vertex_attr_array![0 => Float32x3, 1 => Uint32, 2 => Uint32x3],
            ),
            uniform: pair(
                "vs_uniform_block",
                std::mem::size_of::<[u32; 4]>() as u64,
                &wgpu::vertex_attr_array![0 => Float32x3, 1 => Uint32],
            ),
            meshes,
            group,
            instances: instance_buffer(device, 1024),
            runs: Vec::new(),
        }
    }

    /// Takes the frame's blocks and copies them to the GPU, leaving `staged` the last frame's
    /// room. False where there was no video memory for them.
    #[must_use]
    pub(super) fn upload(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        staged: &mut BlockInstances,
    ) -> bool {
        std::mem::swap(&mut self.runs, &mut staged.runs);
        if staged.instances.is_empty() {
            return true;
        }
        let bytes: &[u8] = bytemuck::cast_slice(&staged.instances);
        if bytes.len() as u64 > self.instances.size() {
            let count = staged.instances.len().next_power_of_two();
            let made = frame_targets::made(device, frame_targets::Kind::Buffers, || {
                instance_buffer(device, count)
            });
            let Some(buffer) = made else {
                return false;
            };
            self.instances = buffer;
        }
        uploads.buffer(encoder, &self.instances, 0, bytes);
        uploads.buffer(
            encoder,
            &self.meshes,
            0,
            bytemuck::cast_slice(&staged.meshes),
        );
        true
    }

    /// Draws `draw`'s run, if it is one of blocks.
    pub(super) fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        draw: &PreparedModelDraw,
        entities: &wgpu::BindGroup,
        indices: &wgpu::Buffer,
        clipped: bool,
    ) -> bool {
        if draw.generation != RUN {
            return false;
        }
        if let Some(&Run {
            first,
            count,
            uniform,
        }) = self.runs.get(draw.slot as usize)
        {
            let pair = if uniform { &self.uniform } else { &self.faces };
            pass.set_pipeline(if clipped {
                &pair.clipped
            } else {
                &pair.pipeline
            });
            pass.set_bind_group(0, entities, &[]);
            pass.set_bind_group(1, &self.group, &[]);
            // Bound at the run's first: OpenGL has no base instance.
            let offset = u64::from(first) * 4;
            pass.set_vertex_buffer(0, self.instances.slice(offset..));
            pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..(VERTICES / 4 * 6) as u32, 0, 0..count);
        }
        true
    }
}

fn instance_buffer(device: &wgpu::Device, words: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Block instances"),
        size: (words * 4) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tnt_instances_retain_flash_and_swell_and_leave_plain_blocks_alone() {
        let mut blocks = BlockInstances::default();
        let cube = |scale: f32, flash: bool| {
            let mut v: Vertex = bytemuck::Zeroable::zeroed();
            v.pos[0] = 0.5 * scale;
            v.layer = if flash { 5 } else { 0 };
            vec![v; VERTICES]
        };
        let block = blocks.mesh(0, || Some(cube(1.0, false))).unwrap();
        for (scale, flash) in [(1.0, false), (1.0, true), (1.125, true), (1.25, false)] {
            let mesh = blocks
                .tnt_mesh(scale, flash, || cube(scale, flash))
                .unwrap();
            assert_ne!(mesh, block);
            assert_eq!(blocks.tnt_mesh(scale, flash, || unreachable!()), Some(mesh));
            for corner in blocks
                .meshes
                .chunks_exact(VERTICES)
                .nth(mesh as usize)
                .unwrap()
            {
                assert_eq!(f32::from_bits(corner[0]), scale * 0.5);
                assert_eq!(corner[7], if flash { 5 } else { 0 });
            }
        }
        assert_eq!(blocks.mesh(1, || Some(cube(1.0, true))), None);
        blocks.clear();
        assert_eq!(blocks.tnt_mesh(1.0, false, Vec::new), None);
    }

    #[test]
    fn uniform_blocks_preserve_bits_and_split_at_face_lights() {
        let mut blocks = BlockInstances::default();
        let mut draws = Vec::new();
        let xyz: [f32; 3] = [0.125, -0.0, -191.125];
        let faces = [1, 0x3f02, 0x1000, 0x000f, 0xabcd, 0xffff];
        for light in 0..=u16::MAX {
            blocks.push_uniform(&mut draws, 0, 63, xyz, light);
        }
        blocks.push(&mut draws, 0, 0, xyz, faces);
        blocks.push_uniform(&mut draws, 0, 1, xyz, 0x0ff0);
        const END: usize = 65536 * 4;
        assert_eq!(
            blocks.runs,
            [
                Run {
                    first: 0,
                    count: 65536,
                    uniform: true
                },
                Run {
                    first: END as u32,
                    count: 1,
                    uniform: false
                },
                Run {
                    first: END as u32 + 7,
                    count: 1,
                    uniform: true
                },
            ]
        );
        assert_eq!(draws.len(), 3);
        for (light, row) in blocks.instances[..END].chunks_exact(4).enumerate() {
            assert_eq!(row[..3], xyz.map(f32::to_bits));
            assert_eq!(row[3] & 0xffff, 63);
            assert_eq!(row[3] >> 16, light as u32);
        }
        let wide: &Instance =
            bytemuck::from_bytes(bytemuck::cast_slice(&blocks.instances[END..END + 7]));
        assert_eq!(wide.lights, faces);
        assert_eq!(blocks.instances[END + 10], 0x0ff00001);

        let mut batched = BlockInstances::default();
        let mut joined = Vec::new();
        batched.push_uniform(&mut joined, 0, 63, xyz, 0);
        batched.extend_uniform(&mut joined, 24, std::iter::empty());
        batched.extend_uniform(&mut joined, 0, (1..=u16::MAX).map(|l| (63, xyz, l)));
        batched.push(&mut joined, 0, 0, xyz, faces);
        batched.extend_uniform(&mut joined, 0, std::iter::once((1, xyz, 0x0ff0)));
        assert_eq!(batched.instances, blocks.instances);
        assert_eq!(batched.runs, blocks.runs);
        assert_eq!(joined.len(), draws.len());
        batched.extend_uniform(&mut joined, 24, [(3, xyz, 0), (2, xyz, 1)].into_iter());
        assert_eq!(joined.len(), 4);
        assert_eq!(joined[3].cpu_vertices, 24);
        assert_eq!(joined[3].slot, 3);
        assert_eq!(
            batched.runs[3],
            Run {
                first: END as u32 + 11,
                count: 2,
                uniform: true
            }
        );
    }

    /// Blocks join one run until vertices of the entity stream come between them, which keeps
    /// the stream's draw order; only a six-faced model becomes a mesh.
    #[test]
    fn runs_break_where_the_entity_stream_continues() {
        let mut blocks = BlockInstances::default();
        let cube = vec![bytemuck::Zeroable::zeroed(); VERTICES];
        assert_eq!(blocks.mesh(7, || Some(cube.clone())), Some(0));
        assert_eq!(blocks.mesh(7, || unreachable!()), Some(0));
        assert_eq!(blocks.mesh(8, || Some(cube[..20].to_vec())), None);
        assert_eq!(blocks.mesh(9, || Some(cube.clone())), Some(1));
        let mut draws = Vec::new();
        for cpu in [0, 0, 4, 4, 4] {
            blocks.push(&mut draws, cpu, 0, [0.0; 3], [0; 6]);
        }
        assert_eq!(
            blocks.runs,
            [
                Run {
                    first: 0,
                    count: 2,
                    uniform: false
                },
                Run {
                    first: 14,
                    count: 3,
                    uniform: false
                },
            ]
        );
        assert_eq!(
            draws.iter().map(|d| d.cpu_vertices).collect::<Vec<_>>(),
            [0, 4]
        );
    }
}
