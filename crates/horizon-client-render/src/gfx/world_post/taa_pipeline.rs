//! Temporal resolve pipelines. Only plain, unscaled TAA can present while writing history.

use super::{HISTORY_FORMAT, Post, TaaResources};

impl Post {
    /// A second attachment may be unavailable even where TAA itself works.
    pub(super) fn native_taa<'a>(
        &self,
        device: &wgpu::Device,
        res: &'a TaaResources,
    ) -> Option<&'a wgpu::RenderPipeline> {
        res.present
            .get_or_init(|| {
                let limits = device.limits();
                if limits.max_color_attachments < 2
                    || limits.max_color_attachment_bytes_per_sample < 16
                {
                    return None;
                }
                gamma(
                    device,
                    &self.shader,
                    &res.pipeline_layout,
                    Some(self.format),
                )
                .ok()
            })
            .as_ref()
    }
}

/// Try a gamma-light resolve. Failure of the two-output variant keeps the copy pass.
pub(super) fn gamma(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    screen: Option<wgpu::TextureFormat>,
) -> Result<wgpu::RenderPipeline, wgpu::Error> {
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let pipeline = make(device, shader, layout, false, screen);
    let error = pollster::block_on(internal.pop()).or(pollster::block_on(validation.pop()));
    error.map_or(Ok(pipeline), Err)
}

/// `fs_taa` for the 2.2-encoded world, or for a pack's linear light (its override).
pub(super) fn make(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    linear: bool,
    screen: Option<wgpu::TextureFormat>,
) -> wgpu::RenderPipeline {
    let unorm = screen.is_some_and(|f| f != HISTORY_FORMAT);
    let constants = [
        ("linear_light", f64::from(u8::from(linear))),
        ("taa_unorm", f64::from(u8::from(unorm))),
    ];
    let target = |format| wgpu::ColorTargetState {
        format,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    };
    let targets = [Some(target(HISTORY_FORMAT)), screen.map(target)];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Horizon TAA"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_post"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(if screen.is_some() {
                "fs_taa_screen"
            } else {
                "fs_taa"
            }),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &constants,
                ..Default::default()
            },
            targets: &targets[..if screen.is_some() { 2 } else { 1 }],
        }),
        multiview_mask: None,
        cache: None,
    })
}
