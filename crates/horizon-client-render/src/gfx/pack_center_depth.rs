//! `centerDepthSmooth`'s input: `depthtex0` at the centre of the screen. A depth texture can
//! only be copied whole, so each frame a one-pixel pass loads that texel into a 1x1 `R32Float`
//! target, copied to one of a few small buffers and read back frames later without waiting for
//! the GPU (as `timing.rs` reads its timestamps); `FrameUniforms` smooths the latest value.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

const SLOTS: usize = 3;
const FREE: u8 = 0;
/// Copied this frame: mapped once the frame is submitted.
const COPIED: u8 = 1;
const PENDING: u8 = 2;
const MAPPED: u8 = 3;
/// One row of a texture copy, the alignment wgpu asks of `bytes_per_row`.
const ROW: u32 = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;

const SHADER: &str = "
@group(0) @binding(0) var depth: texture_depth_2d;
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
}
@fragment fn fs() -> @location(0) vec4<f32> {
    let centre = vec2<i32>(textureDimensions(depth) / 2u);
    return vec4<f32>(textureLoad(depth, centre, 0), 0.0, 0.0, 1.0);
}
";

struct Slot {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
}

// Zero means no usable result. Nonzero ranks occupy the top of 1..=SLOTS,
// oldest first. A slot can be reused after a failed mapping, even if collect
// never observed the failure.
#[derive(Clone, Copy, Default)]
struct CopyOrder {
    ranks: [u8; SLOTS],
}
impl CopyOrder {
    fn recorded(&mut self, slot: usize) {
        const NEWEST: u8 = {
            assert!(SLOTS <= u8::MAX as usize);
            SLOTS as u8
        };
        let replaced = self.ranks[slot];
        for rank in &mut self.ranks {
            if *rank > replaced {
                *rank -= 1;
            }
        }
        self.ranks[slot] = NEWEST;
    }
    fn accept(&mut self, slot: usize) -> bool {
        let ready = self.ranks[slot];
        if ready == 0 {
            return false;
        }
        // Older copies may still be waiting for their map callback. They
        // must be unmapped when ready but may no longer change the depth.
        for rank in &mut self.ranks {
            if *rank <= ready {
                *rank = 0;
            }
        }
        true
    }
}

pub struct CenterDepth {
    slots: Vec<Slot>,
    order: CopyOrder,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    /// The 1x1 target the centre texel is loaded into.
    texel: wgpu::Texture,
    texel_view: wgpu::TextureView,
    /// The bind group of the depth texture it reads, made again when that texture changes.
    group: Option<(wgpu::Texture, wgpu::BindGroup)>,
    /// The depth last read back: GL window depth, 0..1.
    latest: Option<f32>,
}

impl CenterDepth {
    pub fn new(device: &wgpu::Device) -> Self {
        let slots = (0..SLOTS)
            .map(|_| Slot {
                buffer: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Shader pack centre depth"),
                    size: u64::from(ROW),
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                }),
                state: Arc::new(AtomicU8::new(FREE)),
            })
            .collect();
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Shader pack centre depth"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Shader pack centre depth"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Shader pack centre depth"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let format = wgpu::TextureFormat::R32Float;
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Shader pack centre depth"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let texel = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Shader pack centre depth"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let texel_view = texel.create_view(&Default::default());
        Self {
            slots,
            order: CopyOrder::default(),
            pipeline,
            layout,
            texel,
            texel_view,
            group: None,
            latest: None,
        }
    }

    /// Loads the centre texel of `depth` (a `Depth32Float` texture that can be bound) and
    /// copies it into a free slot; with none free (the GPU is behind), this frame is skipped.
    pub fn copy(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        depth: &wgpu::Texture,
    ) {
        let Some((index, slot)) = self
            .slots
            .iter()
            .enumerate()
            .find(|(_, s)| s.state.load(Ordering::Acquire) == FREE)
        else {
            return;
        };
        if self.group.as_ref().is_none_or(|(t, _)| t != depth) {
            let view = depth.create_view(&Default::default());
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Shader pack centre depth"),
                layout: &self.layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                }],
            });
            self.group = Some((depth.clone(), group));
        }
        let Some((_, group)) = &self.group else {
            return;
        };
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Shader pack centre depth"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.texel_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_buffer(
            self.texel.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &slot.buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(ROW),
                    rows_per_image: Some(1),
                },
            },
            self.texel.size(),
        );
        self.order.recorded(index);
        slot.state.store(COPIED, Ordering::Release);
    }

    /// The readback of what the frame copied, to start by calling it right after the frame's
    /// submission: on the submit thread when the frame goes there, as culling's readback.
    pub fn submitted(&mut self) -> Option<impl FnOnce() + Send + 'static> {
        let copied: Vec<_> = self
            .slots
            .iter()
            .filter(|s| s.state.load(Ordering::Acquire) == COPIED)
            .map(|s| {
                s.state.store(PENDING, Ordering::Release);
                (s.buffer.clone(), s.state.clone())
            })
            .collect();
        (!copied.is_empty()).then_some(move || {
            for (buffer, state) in copied {
                buffer
                    .slice(..)
                    .map_async(wgpu::MapMode::Read, move |result| {
                        let next = if result.is_ok() { MAPPED } else { FREE };
                        state.store(next, Ordering::Release);
                    });
            }
        })
    }

    /// The newest depth read back so far, `None` before the first arrives.
    pub fn collect(&mut self, device: &wgpu::Device) -> Option<f32> {
        let _ = device.poll(wgpu::PollType::Poll);
        for (index, slot) in self.slots.iter().enumerate() {
            if slot.state.load(Ordering::Acquire) != MAPPED {
                continue;
            }
            let depth = slot
                .buffer
                .slice(..4)
                .get_mapped_range()
                .ok()
                .map(|bytes| bytemuck::pod_read_unaligned::<f32>(&bytes[..4]));
            slot.buffer.unmap();
            slot.state.store(FREE, Ordering::Release);
            let Some(depth) = depth.filter(|d| d.is_finite()) else {
                continue;
            };
            if self.order.accept(index) {
                self.latest = Some(depth.clamp(0.0, 1.0));
            }
        }
        self.latest
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = crate::gfx::test_gpu::instance();
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        pollster::block_on(adapter.request_device(&Default::default())).ok()
    }

    fn depth_target(
        device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let depth = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = depth.create_view(&Default::default());
        (depth, view)
    }

    fn completed(device: &wgpu::Device, check: &str) {
        let info = device.adapter_info();
        eprintln!(
            "depth readback {check} {:?} {:?}",
            info.backend, info.device_type
        );
    }

    fn clear(encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView, depth: f32) {
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(depth),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
    }

    /// Frames that go to the submit thread start their readback there: the centre depth
    /// follows the frames instead of keeping the first ones' depth.
    #[test]
    fn the_centre_depth_follows_frames_submitted_on_the_submit_thread() {
        let Some((device, queue)) = test_device() else {
            return;
        };
        let queue = super::super::submit::Queue::new(queue, true);
        if !queue.threaded() {
            return;
        }
        let (depth, view) = depth_target(&device, 4, 4);
        let mut center = CenterDepth::new(&device);
        let mut latest = None;
        for frame in 1..=4 * SLOTS {
            let value = frame as f32 / 16.0;
            let mut encoder = device.create_command_encoder(&Default::default());
            clear(&mut encoder, &view, value);
            center.copy(&device, &mut encoder, &depth);
            let after = center
                .submitted()
                .map(|f| Box::new(f) as super::super::submit::AfterSubmit);
            let job = super::super::submit::Job {
                encoder,
                surface: None,
                after,
            };
            assert!(queue.submit_later(job).is_ok());
            queue.wait();
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            latest = center.collect(&device);
            assert_eq!(latest, Some(value), "frame {frame}");
        }
        assert_eq!(latest, Some(0.75));
        completed(&device, "threaded");
    }

    /// A depth texture cleared to a known depth comes back as that depth, a frame or more
    /// later, without the frame waiting for it.
    #[test]
    fn the_centre_depth_comes_back() {
        let Some((device, queue)) = test_device() else {
            return;
        };
        let (depth, view) = depth_target(&device, 9, 7);
        let mut center = CenterDepth::new(&device);
        assert_eq!(center.collect(&device), None);
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.375),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        center.copy(&device, &mut encoder, &depth);
        queue.submit([encoder.finish()]);
        center.submitted().expect("a copy to read back")();
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        assert_eq!(center.collect(&device), Some(0.375));
        // Its slot is free again: every slot can be used once more.
        for _ in 0..SLOTS {
            let mut encoder = device.create_command_encoder(&Default::default());
            center.copy(&device, &mut encoder, &depth);
            queue.submit([encoder.finish()]);
            center.submitted().expect("a free slot")();
        }
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        assert_eq!(center.collect(&device), Some(0.375));
        completed(&device, "immediate");
    }

    #[test]
    fn copy_order_matches_a_list_of_unconsumed_depths() {
        // Explore every reachable slot order. Re-recording a slot models
        // a failed mapping or a nonfinite depth followed by another copy.
        let mut states = vec![(CopyOrder::default(), Vec::<usize>::new())];
        let mut i = 0;
        while i < states.len() {
            let (order, history) = states[i].clone();
            i += 1;
            for slot in 0..SLOTS {
                for record in [true, false] {
                    let mut next = order;
                    let mut expected = history.clone();
                    if record {
                        expected.retain(|&s| s != slot);
                        expected.push(slot);
                        next.recorded(slot);
                    } else {
                        let position = expected.iter().position(|&s| s == slot);
                        assert_eq!(next.accept(slot), position.is_some());
                        if let Some(at) = position {
                            expected.drain(..=at);
                        }
                    }
                    if let Some((known, _)) = states.iter().find(|(_, seen)| seen == &expected) {
                        assert_eq!(known.ranks, next.ranks);
                    } else {
                        states.push((next, expected));
                    }
                }
            }
        }
        assert_eq!(states.len(), 16);
    }

    #[test]
    fn reused_slot_does_not_let_an_older_depth_win() {
        let Some((device, queue)) = test_device() else {
            return;
        };
        let (depth, view) = depth_target(&device, 4, 4);
        let mut center = CenterDepth::new(&device);
        let encode = |center: &mut CenterDepth, value| {
            let mut encoder = device.create_command_encoder(&Default::default());
            clear(&mut encoder, &view, value);
            center.copy(&device, &mut encoder, &depth);
            encoder.finish()
        };
        // Complete the first slot but leave its value uncollected.
        queue.submit([encode(&mut center, 0.25)]);
        center.submitted().unwrap()();
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        // Record into the second slot, then free the first before the
        // next encode. The two later copies arrive in order in one submit.
        let older = encode(&mut center, 0.5);
        assert_eq!(center.collect(&device), Some(0.25));
        let newer = encode(&mut center, 0.75);
        queue.submit([older, newer]);
        center.submitted().unwrap()();
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        assert_eq!(center.collect(&device), Some(0.75));
        assert!(
            center
                .slots
                .iter()
                .all(|slot| slot.state.load(Ordering::Acquire) == FREE)
        );
        completed(&device, "reuse");
    }

    #[test]
    fn delayed_callbacks_cannot_replace_a_newer_depth() {
        let Some((device, queue)) = test_device() else {
            return;
        };
        let (depth, view) = depth_target(&device, 9, 7);
        let mut center = CenterDepth::new(&device);
        let submit = |center: &mut CenterDepth, value| {
            let mut encoder = device.create_command_encoder(&Default::default());
            clear(&mut encoder, &view, value);
            center.copy(&device, &mut encoder, &depth);
            queue.submit([encoder.finish()]);
            center
                .submitted()
                .map(|f| Box::new(f) as super::super::submit::AfterSubmit)
        };
        let mut latest = None;
        for ready in 0..1 << SLOTS {
            // Hold the real map registrations back. Release each possible
            // subset first, then the remaining ones in reverse order.
            let values = std::array::from_fn::<_, SLOTS, _>(|i| {
                ((ready * SLOTS + i) * 13 % 31 + 1) as f32 / 32.0
            });
            let mut after = values.map(|value| submit(&mut center, value));
            assert!(after.iter().all(Option::is_some));
            assert!(submit(&mut center, 1.0).is_none());
            assert_eq!(center.collect(&device), latest);
            for (i, callback) in after.iter_mut().enumerate() {
                if ready & (1 << i) != 0 {
                    callback.take().unwrap()();
                    latest = Some(values[i]);
                }
            }
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            assert_eq!(center.collect(&device), latest);

            // Reuse exactly the freed subset in a single batch. Checking only
            // the newest result would miss a skipped mapping in another slot.
            let mut encoder = device.create_command_encoder(&Default::default());
            let mut fresh = [None; SLOTS];
            for (i, stored) in fresh.iter_mut().enumerate() {
                if ready & (1 << i) != 0 {
                    let value = (SLOTS - i) as f32 / 8.0;
                    clear(&mut encoder, &view, value);
                    center.copy(&device, &mut encoder, &depth);
                    *stored = Some(value);
                    latest = Some(value);
                }
            }
            queue.submit([encoder.finish()]);
            let batch = center
                .submitted()
                .map(|f| Box::new(f) as super::super::submit::AfterSubmit);
            assert_eq!(batch.is_some(), ready != 0);
            if let Some(read) = batch {
                read();
            }
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            for (slot, value) in center.slots.iter().zip(fresh) {
                if let Some(value) = value {
                    assert_eq!(slot.state.load(Ordering::Acquire), MAPPED);
                    let bytes = slot.buffer.slice(..4).get_mapped_range().unwrap();
                    assert_eq!(&bytes[..], bytemuck::bytes_of(&value));
                } else {
                    assert_eq!(slot.state.load(Ordering::Acquire), PENDING);
                }
            }
            assert_eq!(center.collect(&device), latest);

            for callback in after.into_iter().rev().flatten() {
                callback();
            }
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            if ready == 0 {
                latest = values.last().copied();
            }
            assert_eq!(center.collect(&device), latest);
            assert!(center.submitted().is_none());
            assert!(
                center
                    .slots
                    .iter()
                    .all(|slot| slot.state.load(Ordering::Acquire) == FREE)
            );
        }
        completed(&device, "delayed");
    }

    #[test]
    fn only_valid_mappings_advance_the_depth() {
        let Some((device, queue)) = test_device() else {
            return;
        };
        let mut center = CenterDepth::new(&device);
        // Inject readback bytes directly. A depth attachment clear cannot
        // supply every value a mapped buffer can contain.
        let copy = |center: &mut CenterDepth, index: usize, value: f32| {
            let slot = &center.slots[index];
            assert_eq!(slot.state.load(Ordering::Acquire), FREE);
            queue.write_buffer(&slot.buffer, 0, bytemuck::bytes_of(&value));
            queue.submit([]);
            center.order.recorded(index);
            slot.state.store(COPIED, Ordering::Release);
            center
                .submitted()
                .map(|f| Box::new(f) as super::super::submit::AfterSubmit)
                .unwrap()
        };
        let mut latest = None;
        for (invalid, valid, expected) in [
            (f32::NAN, 1.25, 1.0_f32),
            (f32::INFINITY, -1.0, 0.0),
            (f32::NEG_INFINITY, 0.25, 0.25),
        ] {
            let older = copy(&mut center, 0, valid);
            copy(&mut center, 1, invalid)();
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            assert_eq!(center.collect(&device), latest);
            older();
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            latest = Some(expected);
            assert_eq!(center.collect(&device), latest);
        }
        completed(&device, "finite");
    }
}
