use super::*;
use wgpu::util::DeviceExt;

fn fixture() -> Vec<TerrainVertex> {
    let mut vertices = Vec::new();
    for axis in 0..3 {
        for width in 1..=16u32 {
            for height in 1..=16u32 {
                for order in 0..8 {
                    for i in 0..4 {
                        let corner = (order + if order < 4 { i } else { 4 - i }) % 4;
                        let mut pos = [0.0; 3];
                        pos[axis] = if order >= 4 { 16.0 } else { 0.0 };
                        pos[(axis + 1) % 3] = if matches!(corner, 1 | 2) {
                            16.0
                        } else {
                            (16 - width) as f32
                        };
                        pos[(axis + 2) % 3] = if corner >= 2 { height as f32 } else { 0.0 };
                        vertices.push(TerrainVertex {
                            pos,
                            uv: [((i % 2) * 31744) as u16, ((i / 2) * 32768) as u16],
                            layer: 65535,
                            color: 0xffbdbdbd,
                            light: [0, 0xfcfc, 0xfc00, 0x00fc][i],
                        });
                    }
                }
            }
        }
    }
    vertices
}

#[test]
fn every_integer_rectangle_preserves_all_six_vertex_words() {
    let mut vertices = fixture();
    let count = vertices.len() / 4;
    let records = layout(&vertices, &vec![WHITE; count]);
    assert_eq!(records.len(), count);
    for (quad, words) in vertices.as_chunks::<4>().0.iter().zip(&records) {
        assert_eq!(words[5] & FULL, 0);
        for (i, v) in quad.iter().enumerate() {
            assert_eq!(
                bytemuck::bytes_of(&packed_vertex(words, i)),
                bytemuck::bytes_of(v)
            );
        }
    }
    // A slanted face embedded between rectangles must retain every vertex.
    let at = count / 2;
    vertices[at * 4].pos[1] += 0.25;
    let mixed = layout(&vertices, &vec![WHITE; count]);
    assert_eq!(packed_quads(&mixed, count), count - 1);
    let offset = at + mixed[at][0] as usize;
    assert_eq!(
        bytemuck::cast_slice::<_, u8>(&mixed[offset..offset + 4]),
        bytemuck::cast_slice::<_, u8>(&vertices[at * 4..at * 4 + 4])
    );
}

#[test]
fn terrain_shader_reconstructs_the_source_bytes() {
    let instance = crate::gfx::test_gpu::instance();
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let vertices = fixture();
    let count = vertices.len() / 4;
    let records = layout(&vertices, &vec![WHITE; count]);
    assert_eq!(records.len(), count);
    let terrain = include_str!("../../terrain.wgsl");
    let function = &terrain[terrain.find("fn packed_corner(").unwrap()..];
    let function = &function[..function.find("\n}").unwrap() + 2];
    let mut wgsl = String::from("struct ArenaCorner { p: vec3<u32>, r: vec3<u32> }\n");
    wgsl.push_str(function);
    wgsl.push_str(
        r#"
@group(0) @binding(0) var<storage,read> records: array<u32>;
@group(0) @binding(1) var<storage,read_write> out: array<u32>;
@compute @workgroup_size(64)
fn check(@builtin(global_invocation_id) id: vec3<u32>) {
    let p = (id.x / 4u) * 6u;
    let offset = id.x * 6u;
    let corner = packed_corner(vec3(records[p], records[p+1u], records[p+2u]),
                               vec3(records[p+3u], records[p+4u], records[p+5u]), id.x % 4u);
    for (var i=0u; i<3u; i++) {
        out[offset+i] = corner.p[i];
        out[offset+3u+i] = corner.r[i];
    }
}"#,
    );
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(wgsl.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("check"),
        compilation_options: Default::default(),
        cache: None,
    });
    let input = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::cast_slice(&records),
        usage: wgpu::BufferUsages::STORAGE,
    });
    let size = std::mem::size_of_val(vertices.as_slice()) as u64;
    assert_eq!(input.size() * 4, size);
    let buffer = |usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let output = buffer(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
    let readback = buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: input.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: output.as_entire_binding(),
            },
        ],
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        assert!(vertices.len().is_multiple_of(64));
        pass.dispatch_workgroups((vertices.len() / 64) as u32, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, size);
    queue.submit([encoder.finish()]);
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let result = readback.slice(..).get_mapped_range().unwrap();
    for (i, (bytes, vertex)) in result.as_chunks::<24>().0.iter().zip(vertices).enumerate() {
        assert_eq!(bytes, bytemuck::bytes_of(&vertex), "mismatch at vertex {i}");
    }
}
