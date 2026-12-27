//! Test-only observation of the live output. Unlike an export this leaves the
//! world clock, render target, uploads and frame pacing entirely alone.
use super::{ExportFrame, Readbacks, Renderer, Result};
use std::{
    fs::File,
    io::{self, Write},
    sync::mpsc::sync_channel,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub(in crate::gfx) struct Live {
    start: Instant,
    next_slot: u32,
    frames: Readbacks,
    writer: JoinHandle<io::Result<u32>>,
}

impl Live {
    // Submit no more than one image per 60 Hz slot. Do not block the window
    // waiting for the GPU or the disk. Gaps stay in the source timestamps.
    pub(in crate::gfx) fn arm(&mut self) -> Result<bool> {
        let micros = self.start.elapsed().as_micros();
        if micros >= 15_000_000 {
            return Ok(false);
        }
        let slot = (micros * 60 / 1_000_000) as u32;
        if slot < self.next_slot || !self.frames.try_arm(micros as u32)? {
            return Ok(false);
        }
        self.next_slot = slot + 1;
        Ok(true)
    }
}

impl Renderer {
    pub fn begin_live_sample(&mut self) -> Result<[u32; 2]> {
        if !self.supports_frame_export()
            || self.frame_export.is_some()
            || self.live_sample.is_some()
            || self.frame_gen.on
        {
            return Err("need an idle offscreen test renderer with frame generation off".into());
        }
        let size = [self.config.width, self.config.height];
        if u64::from(size[0]) * u64::from(size[1]) > 1920 * 1080 {
            return Err("test capture exceeds the 1080p pixel budget".into());
        }
        let path = std::env::var_os("HORIZON_TEST_FRAME_FILE").ok_or("missing test output")?;
        let mut file = File::create_new(path)?;
        let (out, input) = sync_channel::<ExportFrame>(3);
        let frames = Readbacks::new(&self.device, size, size, out, Duration::from_secs(5))?;
        let recycle = frames.recycle.clone();
        let writer = thread::Builder::new()
            .name("live-sample".into())
            .spawn(move || {
                let mut n = 0;
                for frame in input {
                    file.write_all(&frame.index.to_le_bytes())?;
                    file.write_all(&frame.rgb)?;
                    n += 1;
                    let _ = recycle.try_send(frame.rgb);
                }
                file.flush()?;
                Ok(n)
            })?;
        self.live_sample = Some(Live {
            start: Instant::now(),
            next_slot: 0,
            frames,
            writer,
        });
        Ok(size)
    }

    pub fn finish_live_sample(&mut self) -> Result<(u32, u64)> {
        let mut live = self.live_sample.take().ok_or("no live test sample")?;
        let micros = live.start.elapsed().as_micros() as u64;
        let readback = live.frames.finish();
        let count = live
            .writer
            .join()
            .map_err(|_| "live capture writer panicked")??;
        readback?;
        Ok((count, micros))
    }

    pub(in crate::gfx) fn copy_live_sample(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
    ) -> Result<()> {
        if let Some(live) = &mut self.live_sample
            && live.arm()?
        {
            let source = self.sdr_capture_source(encoder, texture, false);
            self.live_sample
                .as_mut()
                .unwrap()
                .frames
                .copy(encoder, &source)?;
        }
        Ok(())
    }

    pub(in crate::gfx) fn submitted_live_sample(
        &mut self,
        submission: Option<wgpu::SubmissionIndex>,
    ) -> Result<()> {
        if let Some(live) = &mut self.live_sample
            && live.frames.armed()
        {
            live.frames.submitted(submission)?;
        }
        Ok(())
    }
}
