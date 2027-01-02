//! The native Riverlight pack's procedural grass. Each instance is a patch, not a blade.
//! Group similar populations so the GPU can reuse one ribbon index buffer in both passes.
use super::{
    SectionKey, frame_targets, frustum::Frusta, native_pack::NativePack, resident::Visible,
};
use crate::fast_hash::FxHashMap;
use crate::mesher::{BLADE_BUCKETS, BladeInstance, BladePatch, MAX_BLADES};
use wgpu::util::DeviceExt;

#[derive(Clone, Copy)]
pub(super) struct Settings {
    density: f32,
    wind: f32,
}

impl Settings {
    pub(super) fn for_pack(id: &str, options: &[(String, f64)]) -> Option<Self> {
        if id != "riverlight" {
            return None;
        }
        let value = |name: &str, default: f32| {
            options
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, n)| *n as f32)
                .filter(|n| n.is_finite())
                .unwrap_or(default)
        };
        let density = value("BLADE_DENSITY", 0.75).clamp(0.0, 3.0);
        (density > 0.0).then(|| Self {
            density,
            wind: value("WIND_SPEED", 1.0).clamp(0.0, 2.0),
        })
    }

    pub(super) fn append(self, text: &mut String, shadow: bool) {
        let camera = if text.contains("camera_block:") {
            "vec2<f32>(frame.camera_block.xz & vec2<i32>(1023)) + frame.camera_fraction.xz"
        } else {
            "frame.camera_position.xz - floor(frame.camera_position.xz / 1024.0) * 1024.0"
        };
        text.push('\n');
        text.push_str(include_str!("riverlight_blade.wgsl"));
        text.push_str(&format!(
            "
fn horizon_blade(input: BladeInput) -> BladePoint {{
    return riverlight_blade(input, frame.time, frame.rain, {:?}, {:?}, {camera});
}}
",
            self.wind, self.density
        ));
        text.push_str(if shadow { SHADOW } else { MATERIAL });
    }
}

pub(super) const VERTEX: &str = "horizon_blade_vs";

const MATERIAL: &str = "
@vertex fn horizon_blade_vs(input: BladeInput) -> HorizonMaterialOut {
    let p = horizon_blade(input);
    // Blade edges are triangles, so skip the atlas cutout. The sprite ID still selects
    // the pack material, which uses the relief channel for the blade's roughness.
    var out = horizon_material_out(p.position, p.uv, p.layer | 0x8000u,
        vec4(p.color.rgb, 1.0), p.light, vec2<u32>(0u), p.ao);
    out.normal = p.normal;
    out.displaced = p.roughness;
    if !p.live { out.clip = vec4(0.0, 0.0, -2.0, 1.0); }
    return out;
}
@fragment fn horizon_blade_fs(input: HorizonMaterialOut) -> HorizonMaterialSolid {
    return horizon_material_solid(input);
}
";

const SHADOW: &str = "
@vertex fn horizon_blade_vs(input: BladeInput) -> @builtin(position) vec4<f32> {
    let p = horizon_blade(input);
    if !p.live { return vec4(0.0, 0.0, -2.0, 1.0); }
    return horizon_shadow_vertex(p.position, p.uv, p.layer, vec4(p.color.rgb, 1.0)).clip;
}
@fragment fn horizon_blade_fs() {}
";

pub(super) fn layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRS: [wgpu::VertexAttribute; 5] = wgpu::vertex_attr_array![
        0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Uint32x2
    ];
    wgpu::VertexBufferLayout {
        array_stride: size_of::<BladeInstance>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &ATTRS,
    }
}

fn ribbons() -> Vec<u32> {
    let mut indices = Vec::with_capacity(MAX_BLADES as usize * 24);
    for blade in 0..MAX_BLADES {
        for j in 0..8 {
            let v = blade * 10 + j;
            indices.extend([v + (j & 1), v + 1 - (j & 1), v + 2]);
        }
    }
    indices
}

#[derive(Default)]
struct Bucket {
    instances: Vec<BladeInstance>,
    blades: u32,
}

struct Draw {
    indices: u32,
    instances: std::ops::Range<u32>,
}

pub(super) struct Blades {
    density: f32,
    indices: wgpu::Buffer,
    instances: Option<wgpu::Buffer>,
    buckets: [Bucket; BLADE_BUCKETS],
    upload: Vec<BladeInstance>,
    view: Vec<Draw>,
    shadow: Vec<Draw>,
}

impl Blades {
    pub(super) fn new(device: &wgpu::Device, settings: Settings) -> Box<Self> {
        let indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Riverlight blade ribbons"),
            contents: bytemuck::cast_slice(&ribbons()),
            usage: wgpu::BufferUsages::INDEX,
        });
        Box::new(Self {
            density: settings.density,
            indices,
            instances: None,
            buckets: std::array::from_fn(|_| Bucket::default()),
            upload: Vec::new(),
            view: Vec::new(),
            shadow: Vec::new(),
        })
    }

    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        patches: &FxHashMap<SectionKey, Vec<BladePatch>>,
        camera: Frusta,
        view: &[Visible],
        shadow: &[Visible],
    ) -> bool {
        self.upload.clear();
        for (sections, draws, cull) in [
            (view, &mut self.view, true),
            (shadow, &mut self.shadow, false),
        ] {
            draws.clear();
            for s in sections {
                // Even the longest-lived strips fade out within 30 blocks of the eye.
                if s.origin.iter().any(|&v| !(-48.0..=32.0).contains(&v)) {
                    continue;
                }
                let Some(patches) = patches.get(&s.key) else {
                    continue;
                };
                for patch in patches {
                    if let Some((bucket, count, instance)) = patch.instance(s.origin, self.density)
                    {
                        // A section can straddle the camera while most of its patches are
                        // offscreen. Keep those patches in the light's list for shadows.
                        if cull {
                            let point = |i: usize| glam::Vec3::from_slice(&instance.corners[i]);
                            let center = 0.5 * (point(0) + point(2));
                            let radius = if instance.corners[3][3] > 0.0 {
                                1.15
                            } else {
                                2.1
                            };
                            if !camera.0.intersects_sphere(center, radius)
                                && !camera
                                    .1
                                    .is_some_and(|f| f.intersects_sphere(center, radius))
                            {
                                continue;
                            }
                        }
                        let group = &mut self.buckets[bucket];
                        group.blades = group.blades.max(count);
                        group.instances.push(instance);
                    }
                }
            }
            for bucket in &mut self.buckets {
                if bucket.instances.is_empty() {
                    continue;
                }
                let start = self.upload.len() as u32;
                self.upload.append(&mut bucket.instances);
                draws.push(Draw {
                    indices: bucket.blades * 24,
                    instances: start..self.upload.len() as u32,
                });
                bucket.blades = 0;
            }
        }
        self.write(device, queue)
    }

    fn write(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> bool {
        if self.upload.is_empty() {
            return true;
        }
        let data = bytemuck::cast_slice(&self.upload);
        let size = data.len() as u64;
        if self
            .instances
            .as_ref()
            .is_none_or(|buffer| buffer.size() < size)
        {
            let Some(buffer) = frame_targets::buffer(
                device,
                "Riverlight visible blade patches",
                size.next_power_of_two(),
                wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            ) else {
                return false;
            };
            self.instances = Some(buffer);
        }
        queue.write_buffer(self.instances.as_ref().expect("blade upload"), 0, data);
        true
    }

    #[cfg(test)]
    pub(super) fn test_patch(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        self.upload.push(BladeInstance {
            corners: [
                [0.0, 0.0, 0.0, 42.0],
                [1.0, 0.0, 0.0, 3.0],
                [1.0, 0.0, 1.0, 240.0],
                [0.0, 0.0, 1.0, 0.0],
            ],
            material: [0, 240],
        });
        for draws in [&mut self.view, &mut self.shadow] {
            draws.push(Draw {
                indices: 72,
                instances: 0..1,
            });
        }
        assert!(self.write(device, queue));
    }

    pub(super) fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        pipeline: &wgpu::RenderPipeline,
        frame: &wgpu::BindGroup,
        shadow: bool,
    ) {
        let draws = if shadow { &self.shadow } else { &self.view };
        if draws.is_empty() {
            return;
        }
        pass.set_pipeline(pipeline);
        pass.set_bind_group(horizon_shader_api::stages::GROUP, frame, &[]);
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.set_vertex_buffer(0, self.instances.as_ref().expect("blade upload").slice(..));
        for draw in draws {
            pass.draw_indexed(0..draw.indices, 0, draw.instances.clone());
        }
    }
}

impl NativePack {
    pub(super) fn draw_blades(&self, pass: &mut wgpu::RenderPass<'_>, msaa: bool) {
        if let Some(blades) = &self.blades
            && let Some((pipelines, frame)) = self.terrain()
            && let Some(pipeline) = if msaa {
                &pipelines.blades_msaa
            } else {
                &pipelines.blades
            }
        {
            blades.draw(pass, pipeline, frame, false);
        }
    }
}
