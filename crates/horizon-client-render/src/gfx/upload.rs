//! Per-frame uploads through one reused staging belt. `Queue::write_buffer`
//! and `Queue::write_texture` create a fresh staging buffer for every call (on
//! Metal a kernel call each), which made the animated sprites' few hundred
//! texture writes a spike on every tick that changes a frame. The belt keeps a
//! few mapped buffers and records the copies into the frame's encoder instead.
use std::num::NonZeroU64;

/// Large enough for a tick of animated sprites at 16x16 with every mip level.
const CHUNK: u64 = 1 << 20;

/// Keep complete rows when possible. A row wider than the belt chunk
/// becomes a series of single-row copies. RGBA8 and the chunk are both
/// multiples of four bytes, so at least one texel always fits.
fn texture_tile(chunk: u64, width: u32, height: u32) -> (u32, u32, u32) {
    let cols = u64::from(width).min(chunk / 4) as u32;
    let row = u64::from(cols) * 4;
    let pitch = row.next_multiple_of(u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT));
    let rows = u64::from(height).min(1 + (chunk - row) / pitch);
    (
        cols,
        rows as u32,
        u32::try_from(pitch).expect("valid texture width"),
    )
}

/// Source offsets and row pitch have separate requirements. The belt
/// also enforces MAP_ALIGNMENT. Use texel alignment for RGBA8 on Vulkan.
/// On DX12 a 512-byte placement avoids wgpu's intermediate copy on
/// devices without unrestricted buffer-to-texture copies.
fn texture_alignment(backend: wgpu::Backend) -> NonZeroU64 {
    let alignment = match backend {
        wgpu::Backend::Vulkan => 4,
        wgpu::Backend::Dx12 => 512,
        _ => u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT),
    };
    NonZeroU64::new(alignment).unwrap()
}

pub struct Uploads {
    texture_alignment: NonZeroU64,
    belt: wgpu::util::StagingBelt,
    chunk: u64,
    #[cfg(test)]
    largest_slice: u64,
}

impl Uploads {
    pub fn new(device: &wgpu::Device) -> Self {
        Self::with_chunk(device, CHUNK)
    }
    /// Split buffer and texture writes so each mapped slice fits this chunk.
    pub fn with_chunk(device: &wgpu::Device, chunk: u64) -> Self {
        assert!(chunk > 0 && chunk.is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT));
        Self {
            texture_alignment: texture_alignment(device.adapter_info().backend),
            belt: wgpu::util::StagingBelt::new(device.clone(), chunk),
            chunk,
            #[cfg(test)]
            largest_slice: 0,
        }
    }
    /// A larger request would leave a permanently oversized buffer in the belt.
    fn allocate(&mut self, size: NonZeroU64, alignment: NonZeroU64) -> wgpu::BufferSlice<'_> {
        debug_assert!(size.get() <= self.chunk);
        #[cfg(test)]
        {
            self.largest_slice = self.largest_slice.max(size.get());
        }
        self.belt.allocate(size, alignment)
    }
    /// Copy tightly packed RGBA8 `pixels` (`width` by `height`) into one mip
    /// level of one array layer, padding rows to the copy alignment.
    pub fn texture(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        destination: wgpu::TexelCopyTextureInfo<'_>,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) {
        if width == 0 || height == 0 {
            return;
        }
        let stride = width as usize * 4;
        assert_eq!(pixels.len(), stride * height as usize);
        let (cols, rows, pitch) = texture_tile(self.chunk, width, height);
        let alignment = self.texture_alignment;
        for y in (0..height).step_by(rows as usize) {
            let h = rows.min(height - y);
            for x in (0..width).step_by(cols as usize) {
                let w = cols.min(width - x);
                let row = w as usize * 4;
                // Padding separates rows. Nothing follows the last row.
                let bytes = (h as usize - 1) * pitch as usize + row;
                let slice = self.allocate(NonZeroU64::new(bytes as u64).unwrap(), alignment);
                let offset = y as usize * stride + x as usize * 4;
                {
                    let mut view = slice
                        .get_mapped_range_mut()
                        .expect("staging belt slices are mapped");
                    if row == pitch as usize && row == stride {
                        view.slice(..)
                            .copy_from_slice(&pixels[offset..offset + bytes]);
                    } else {
                        for i in 0..h as usize {
                            let src = offset + i * stride;
                            let dst = i * pitch as usize;
                            view.slice(dst..dst + row)
                                .copy_from_slice(&pixels[src..src + row]);
                        }
                    }
                }
                let mut at = destination;
                at.origin.x += x;
                at.origin.y += y;
                encoder.copy_buffer_to_texture(
                    wgpu::TexelCopyBufferInfo {
                        buffer: slice.buffer(),
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: slice.offset(),
                            bytes_per_row: Some(pitch),
                            rows_per_image: Some(h),
                        },
                    },
                    at,
                    wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }
    }
    /// Copy `bytes` into `target` at `offset`, as `Queue::write_buffer`
    /// would, in the encoder's order.
    pub fn buffer(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::Buffer,
        offset: u64,
        bytes: &[u8],
    ) {
        let Some(size) = NonZeroU64::new(bytes.len() as u64) else {
            return;
        };
        assert!(
            offset.is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT)
                && size.get().is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT),
            "buffer upload at {offset} of {size} bytes must be 4-byte aligned"
        );
        let alignment = NonZeroU64::new(wgpu::COPY_BUFFER_ALIGNMENT).expect("non-zero alignment");
        // A single rounded-up allocation for each doubling can strand
        // several generations of oversized staging buffers in the belt.
        // Each slice now fits a normal chunk. All copies share the encoder
        // and retire under the same submission, preserving write order.
        let mut dest = offset;
        for part in bytes.chunks(self.chunk as usize) {
            let len = NonZeroU64::new(part.len() as u64).expect("nonempty chunk");
            let slice = self.allocate(len, alignment);
            encoder.copy_buffer_to_buffer(slice.buffer(), slice.offset(), target, dest, len.get());
            slice
                .get_mapped_range_mut()
                .expect("staging belt slices are mapped")
                .slice(..)
                .copy_from_slice(part);
            dest += len.get();
        }
    }
    /// Close this frame's staging buffers: they come back for reuse once the
    /// encoder's submission finishes on the GPU.
    pub fn finish(&mut self, encoder: &wgpu::CommandEncoder) {
        self.belt.finish_and_recall_on_submit(encoder);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = crate::gfx::test_gpu::instance();
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        pollster::block_on(adapter.request_device(&Default::default())).ok()
    }

    // CI requires all four markers. A test can return early when a
    // developer has no adapter, even though libtest counts that as a pass.
    fn readback_complete(device: &wgpu::Device, check: &str) {
        let info = device.adapter_info();
        eprintln!(
            "upload readback {check} {:?} {:?}",
            info.backend, info.device_type
        );
    }

    /// Every mip level of one layer, read back as tightly packed RGBA8.
    fn read_back(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        layer: u32,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        for level in 0..texture.mip_level_count() {
            let edge = texture.width() >> level;
            let padded = (edge * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(padded * edge),
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: level,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: layer,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded),
                        rows_per_image: Some(edge),
                    },
                },
                wgpu::Extent3d {
                    width: edge,
                    height: edge,
                    depth_or_array_layers: 1,
                },
            );
            queue.submit([encoder.finish()]);
            buffer
                .slice(..)
                .map_async(wgpu::MapMode::Read, |r| r.unwrap());
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let data = buffer.slice(..).get_mapped_range().unwrap();
            for row in data.chunks(padded as usize) {
                out.extend_from_slice(&row[..edge as usize * 4]);
            }
        }
        out
    }

    #[test]
    fn belt_uploads_match_queue_writes_on_every_mip_level() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let texture = || {
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 16,
                    height: 16,
                    depth_or_array_layers: 3,
                },
                mip_level_count: 5,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        let (expected, actual) = (texture(), texture());
        let mut uploads = Uploads::new(&device);
        // Two frames, so the second reuses the belt's recalled buffers.
        for frame in 0..2u8 {
            let mut encoder = device.create_command_encoder(&Default::default());
            for level in 0..5 {
                let edge = 16 >> level;
                let pixels: Vec<u8> = (0..edge * edge * 4)
                    .map(|i| {
                        (i as u8)
                            .wrapping_mul(31)
                            .wrapping_add(level as u8 * 7 + frame)
                    })
                    .collect();
                let at = |texture| wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: level,
                    origin: wgpu::Origin3d { x: 0, y: 0, z: 1 },
                    aspect: wgpu::TextureAspect::All,
                };
                queue.write_texture(
                    at(&expected),
                    &pixels,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(edge * 4),
                        rows_per_image: Some(edge),
                    },
                    wgpu::Extent3d {
                        width: edge,
                        height: edge,
                        depth_or_array_layers: 1,
                    },
                );
                uploads.texture(&mut encoder, at(&actual), edge, edge, &pixels);
            }
            uploads.finish(&encoder);
            queue.submit([encoder.finish()]);
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            assert_eq!(
                read_back(&device, &queue, &actual, 1),
                read_back(&device, &queue, &expected, 1),
                "frame {frame}"
            );
        }
        readback_complete(&device, "mips");
    }

    #[test]
    fn texture_tiles_fit_and_take_every_available_row() {
        // Include devices without an adapter in this check. Brute-force
        // the largest complete rectangle independently of the planner.
        for chunk in (4..=1032).step_by(4).chain([4096, 65536, CHUNK]) {
            for width in [1, 2, 63, 64, 65, 127, 128, 129, 251, 8192, 16384] {
                for height in [1, 2, 3, 5, 17, 128, 16384] {
                    let (cols, rows, pitch) = texture_tile(chunk, width, height);
                    assert!(cols > 0 && cols <= width && rows > 0 && rows <= height);
                    let bytes = u64::from(cols) * 4;
                    assert!(bytes <= chunk);
                    assert!(cols == width || (rows == 1 && bytes + 4 > chunk));
                    let stride = u64::from(pitch);
                    assert!(stride >= bytes && stride < bytes + 256 && stride.is_multiple_of(256));
                    let mut remaining = chunk - bytes;
                    let mut expected = 1;
                    while expected < height && remaining >= stride {
                        remaining -= stride;
                        expected += 1;
                    }
                    assert_eq!(rows, expected);
                }
            }
        }
        assert_eq!(texture_alignment(wgpu::Backend::Dx12).get(), 512);
        assert_eq!(texture_alignment(wgpu::Backend::Vulkan).get(), 4);
    }

    #[test]
    fn partial_texture_writes_stay_in_the_belt_and_match_every_layer() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let texture = || {
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 256,
                    height: 256,
                    depth_or_array_layers: 3,
                },
                mip_level_count: 3,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        let (expected, actual) = (texture(), texture());
        let mut limits = Vec::new();
        // Includes a chunk smaller than one texel row, a padded stride
        // larger than the chunk, an exact fit and partial final stripes.
        for (chunk, width, height) in [
            (65536, 251u32, 245u32),
            (4096, 67, 17),
            (512, 129, 9),
            (508, 130, 13),
            (260, 65, 7),
            (256, 64, 17),
            (252, 65, 5),
            (4, 3, 4),
        ] {
            let mut uploads = Uploads::with_chunk(&device, chunk);
            for frame in 0..2u8 {
                let mut encoder = device.create_command_encoder(&Default::default());
                for (pass, layer) in [1, 2, 1].into_iter().enumerate() {
                    for level in 0..3 {
                        let w = (width >> level).max(1);
                        let h = (height >> level).max(1);
                        let pixels: Vec<u8> = (0..w * h * 4)
                            .map(|i| {
                                ((i ^ (i >> 8) ^ (i >> 16)) as u8)
                                    .wrapping_add(frame + pass as u8 * 11 + level as u8 * 17)
                            })
                            .collect();
                        let at = |texture| wgpu::TexelCopyTextureInfo {
                            texture,
                            mip_level: level,
                            origin: wgpu::Origin3d {
                                x: 1 + pass as u32 / 2,
                                y: 1 + pass as u32 / 2,
                                z: layer,
                            },
                            aspect: wgpu::TextureAspect::All,
                        };
                        queue.write_texture(
                            at(&expected),
                            &pixels,
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(w * 4),
                                rows_per_image: Some(h),
                            },
                            wgpu::Extent3d {
                                width: w,
                                height: h,
                                depth_or_array_layers: 1,
                            },
                        );
                        uploads.texture(&mut encoder, at(&actual), w, h, &pixels);
                        uploads.texture(&mut encoder, at(&actual), 0, h, &[]);
                        uploads.texture(&mut encoder, at(&actual), w, 0, &[]);
                    }
                }
                uploads.finish(&encoder);
                queue.submit([encoder.finish()]);
                for layer in 0..3 {
                    assert!(
                        read_back(&device, &queue, &actual, layer)
                            == read_back(&device, &queue, &expected, layer),
                        "chunk {chunk}, frame {frame}, layer {layer}"
                    );
                }
            }
            limits.push((chunk, uploads.largest_slice));
        }
        assert!(
            limits.iter().all(|(limit, actual)| actual <= limit),
            "{limits:?}"
        );
        readback_complete(&device, "tiles");
    }

    /// Staging buffers the belt holds, once every submitted frame is done
    /// with them. The belt only reports its buffers through `Debug`.
    fn kept_buffers(device: &wgpu::Device, uploads: &mut Uploads) -> usize {
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        // Finishing an empty frame takes back every recalled buffer.
        uploads.finish(&device.create_command_encoder(&Default::default()));
        let belt = format!("{:?}", uploads.belt);
        let count = |field: &str| -> usize {
            let at = belt.find(&format!("{field}: ")).expect(&belt) + field.len() + 2;
            let digits = belt[at..].split(|c: char| !c.is_ascii_digit()).next();
            digits.and_then(|d| d.parse().ok()).expect(&belt)
        };
        count("active_chunks") + count("closed_chunks") + count("free_chunks")
    }

    /// #2826: a write larger than the chunk that grows a little every frame
    /// (the entity batch while mobs appear) got a new exact-size buffer each
    /// frame, all of them kept, until the game ran out of memory.
    #[test]
    fn growing_large_writes_reuse_the_belt_buffers() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        const CHUNK: u64 = 1 << 16;
        const TARGET: usize = 4 * CHUNK as usize;
        let target = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: TARGET as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: TARGET as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut uploads = Uploads::with_chunk(&device, CHUNK);
        let mut expected = vec![0u8; TARGET];
        let frames = 64;
        for frame in 0..frames {
            let mut encoder = device.create_command_encoder(&Default::default());
            // One small write, then the large one, 1.5 to 3.5 chunks long.
            uploads.buffer(&mut encoder, &target, TARGET as u64 - 4, &[9; 4]);
            expected[TARGET - 4..].fill(9);
            let len = (3 * CHUNK as usize / 2 + frame * 2048).next_multiple_of(4);
            let bytes: Vec<u8> = (0..len).map(|i| (i + frame) as u8).collect();
            uploads.buffer(&mut encoder, &target, 0, &bytes);
            expected[..len].copy_from_slice(&bytes);
            encoder.copy_buffer_to_buffer(&target, 0, &readback, 0, TARGET as u64);
            uploads.finish(&encoder);
            queue.submit([encoder.finish()]);
            readback
                .slice(..)
                .map_async(wgpu::MapMode::Read, |r| r.unwrap());
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            // Only the written bytes land: the rest of the target is untouched.
            assert!(
                *readback.slice(..).get_mapped_range().unwrap() == expected[..],
                "frame {frame}"
            );
            readback.unmap();
        }
        // The 4-byte write and the tail share a chunk. The largest transfer
        // has three complete chunks, so four buffers suffice for all 64 frames.
        let kept = kept_buffers(&device, &mut uploads);
        assert!(
            uploads.largest_slice <= CHUNK,
            "largest staging request was {} bytes for a {CHUNK}-byte chunk",
            uploads.largest_slice
        );
        assert!(
            kept <= 4,
            "the belt kept {kept} buffers over {frames} frames"
        );
        readback_complete(&device, "growth");
    }

    #[test]
    fn belt_buffer_writes_land_in_order_at_their_offsets() {
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let target = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut uploads = Uploads::new(&device);
        let mut expected = [0u8; 64];
        for frame in 0..3u8 {
            let mut encoder = device.create_command_encoder(&Default::default());
            // Overlapping writes: the later one wins, as with the queue.
            for (offset, len, value) in [(0, 32, frame + 1), (16, 32, frame + 10), (60, 4, 7)] {
                let bytes = vec![value; len];
                uploads.buffer(&mut encoder, &target, offset as u64, &bytes);
                expected[offset..offset + len].copy_from_slice(&bytes);
            }
            uploads.buffer(&mut encoder, &target, 0, &[]);
            encoder.copy_buffer_to_buffer(&target, 0, &readback, 0, 64);
            uploads.finish(&encoder);
            queue.submit([encoder.finish()]);
            readback
                .slice(..)
                .map_async(wgpu::MapMode::Read, |r| r.unwrap());
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            assert_eq!(
                *readback.slice(..).get_mapped_range().unwrap(),
                expected[..]
            );
            readback.unmap();
        }
        readback_complete(&device, "overlap");
    }
}
