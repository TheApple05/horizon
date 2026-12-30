use super::*;
use crate::{
    noise::{NoiseBuildError, NoiseStack, SmearedPerlinNoise},
    random::RandomSource,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShiftNoiseKind {
    Shift,
    ShiftA,
    ShiftB,
}

/// Compile the three offset-noise variants without changing their bulk paths.
pub fn compile_shift_noise(noise: Arc<dyn Noise>, kind: ShiftNoiseKind) -> Arc<dyn DensitySampler> {
    if kind == ShiftNoiseKind::ShiftB {
        return Arc::new(ShiftBSampler { noise });
    }
    Arc::new(UnarySampler {
        input: Arc::new(NoiseSampler {
            noise,
            xz_scale: 0.25,
            y_scale: if kind == ShiftNoiseKind::ShiftA {
                0.0
            } else {
                0.25
            },
        }),
        operation: UnaryOp::Multiply(4.0),
    })
}
#[derive(Clone, Debug)]
struct ShiftBSampler {
    noise: Arc<dyn Noise>,
}
impl DensitySampler for ShiftBSampler {
    fn sample_value(
        &self,
        _: &mut SamplerContext,
        [x, _, z]: [i32; 3],
    ) -> Result<f32, SampleError> {
        Ok(self.noise.get3(z as f64 * 0.25, x as f64 * 0.25, 0.0) * 4.0)
    }
    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        check_buffer(buffer, volume)?;
        let [sx, sy, sz] = volume.sizes();
        let [mx, _, mz] = volume.minimum();
        let [dx, _, dz] = volume.steps();
        let transposed = DensityVolume::new([sz as i32, sx as i32, 1], [mz, mx, 0], [dz, dx, 1])?;
        context.with_buffer(transposed.size(), |_, plane| {
            plane.fill(0.0);
            self.noise
                .add_to_volume(plane, transposed, 0.25, 0.25, 4.0)?;
            for z in 0..sz {
                for x in 0..sx {
                    let start = (x + z * sx) * sy;
                    buffer[start..start + sy].fill(plane[x + z * sx]);
                }
            }
            Ok(())
        })
    }
}

/// Parameters for vanilla's old blended terrain density function. Serialized
/// codec limits and compile-context seed lookup are separate integration work.
#[derive(Clone, Copy, Debug)]
pub struct BlendedNoise {
    pub xz_scale: f64,
    pub y_scale: f64,
    pub xz_factor: f64,
    pub y_factor: f64,
    pub smear_scale_multiplier: f64,
}
#[derive(Clone, Debug)]
pub struct BlendedFbmSet {
    pub min_limit: NoiseStack,
    pub max_limit: NoiseStack,
    pub main: NoiseStack,
}
impl BlendedNoise {
    pub fn create_fbm_set(
        &self,
        random: &mut impl RandomSource,
    ) -> Result<BlendedFbmSet, NoiseBuildError> {
        let ([min_limit, max_limit], main) = self.stacks(random, create_blended_fbm)?;
        Ok(BlendedFbmSet {
            min_limit,
            max_limit,
            main,
        })
    }
    // Always draw both limit stacks before the selector. Only the storage
    // for their octaves differs between the two compiled forms.
    fn stacks<R: RandomSource, T>(
        &self,
        random: &mut R,
        limit: impl Fn(&mut R, i32, f64, f64) -> Result<T, NoiseBuildError>,
    ) -> Result<([T; 2], NoiseStack), NoiseBuildError> {
        let smear = (684.412 * self.y_scale) * self.smear_scale_multiplier;
        let mut next = || limit(random, -15, smear, 0.9999847412109375);
        let limits = [next()?, next()?];
        let main = create_blended_fbm(random, -7, smear / self.y_factor, 12.75)?;
        Ok((limits, main))
    }

    /// Compile a fixed terrain blend for seeded generation. Both limits are
    /// pure smeared Perlin octaves, so bulk sampling can omit values that
    /// interpolation discards. Use [Self::compile] for a mutable [LerpSampler].
    pub fn compile_terrain(
        &self,
        random: &mut impl RandomSource,
    ) -> Result<Arc<dyn DensitySampler>, NoiseBuildError> {
        let (limits, main) = self.stacks(random, Limit::new)?;
        Ok(Arc::new(TerrainBlend {
            alpha: self.selector(main),
            limits,
            xz_scale: 684.412 * self.xz_scale,
            y_scale: 684.412 * self.y_scale,
        }))
    }

    pub fn compile(&self, random: &mut impl RandomSource) -> Result<LerpSampler, NoiseBuildError> {
        let layers = self.create_fbm_set(random)?;
        let xz_scale = 684.412 * self.xz_scale;
        let y_scale = 684.412 * self.y_scale;
        let min_limit = Arc::new(NoiseSampler {
            noise: Arc::new(layers.min_limit),
            xz_scale,
            y_scale,
        });
        let max_limit = Arc::new(NoiseSampler {
            noise: Arc::new(layers.max_limit),
            xz_scale,
            y_scale,
        });
        let alpha = self.selector(layers.main);
        Ok(LerpSampler {
            alpha,
            first: DensityValue::Sampler(min_limit),
            second: DensityValue::Sampler(max_limit),
        })
    }
    fn selector(&self, main: NoiseStack) -> Arc<dyn DensitySampler> {
        let main = Arc::new(NoiseSampler {
            noise: Arc::new(main),
            xz_scale: (684.412 * self.xz_scale) / self.xz_factor,
            y_scale: (684.412 * self.y_scale) / self.y_factor,
        });
        let shifted = Arc::new(UnarySampler {
            input: main,
            operation: UnaryOp::Add(0.5),
        });
        Arc::new(UnarySampler {
            input: shifted,
            operation: UnaryOp::Clamp { min: 0.0, max: 1.0 },
        })
    }
    pub fn range(&self) -> Result<Interval, IntervalError> {
        let smear = (684.412 * self.y_scale) * self.smear_scale_multiplier;
        let mut range = Interval::exact(0.0)?;
        let mut frequency = 1.0;
        let mut amplitude = 0.9999847412109375 / 65535.0;
        for _ in 0..16 {
            let base = Interval::symmetric(((smear * frequency).abs() + 2.0) as f32)?;
            range = range.add_range(base.multiply_range(Interval::exact(amplitude as f32)?));
            frequency /= 2.0;
            amplitude *= 2.0;
        }
        Ok(range)
    }
}

/// Construct high-to-low frequency smeared octaves, consuming the caller's
/// stream directly. The public API caps work at 4096 layers before any draws.
pub fn create_blended_fbm(
    random: &mut impl RandomSource,
    first_octave: i32,
    smear: f64,
    amplitude: f64,
) -> Result<NoiseStack, NoiseBuildError> {
    let mut builder = NoiseStack::builder();
    for (noise, frequency, amplitude) in blended_octaves(random, first_octave, smear, amplitude)? {
        builder.add(Arc::new(noise), frequency, amplitude);
    }
    Ok(builder.build()?)
}

fn blended_octaves(
    random: &mut impl RandomSource,
    first_octave: i32,
    smear: f64,
    amplitude: f64,
) -> Result<impl Iterator<Item = (SmearedPerlinNoise, f64, f32)>, NoiseBuildError> {
    if first_octave > 0 {
        return Err(NoiseBuildError::PositiveLegacyOctaves);
    }
    if first_octave < -4095 {
        return Err(NoiseBuildError::TooManyOctaves);
    }
    let count = 1 - first_octave;
    let power = if count > 1023 {
        f64::INFINITY
    } else {
        f64::from_bits(((count + 1023) as u64) << 52)
    };
    let mut amplitude = amplitude / (power - 1.0);
    let mut frequency = 1.0;
    Ok((0..count).map(move |_| {
        let layer = (
            SmearedPerlinNoise::new(random, smear * frequency),
            frequency,
            amplitude as f32,
        );
        frequency /= 2.0;
        amplitude *= 2.0;
        layer
    }))
}

#[derive(Debug)]
struct Limit {
    octaves: Vec<(SmearedPerlinNoise, f64, f32)>,
}

impl Limit {
    fn new(
        random: &mut impl RandomSource,
        first_octave: i32,
        smear: f64,
        amplitude: f64,
    ) -> Result<Self, NoiseBuildError> {
        let layers: Vec<_> = blended_octaves(random, first_octave, smear, amplitude)?.collect();
        // NoiseStack checks ranges after drawing every layer in this limit.
        for (noise, _, _) in &layers {
            noise.range()?;
        }
        Ok(Self { octaves: layers })
    }
}

#[derive(Debug)]
struct TerrainBlend {
    alpha: Arc<dyn DensitySampler>,
    limits: [Limit; 2],
    xz_scale: f64,
    y_scale: f64,
}

impl TerrainBlend {
    // Checking every lane costs more than it saves for noisy blends.
    // Probe at most 64 groups and prefer the full loop below one hit in
    // eight. This only selects a loop. Each omission still checks all lanes.
    fn use_sparse_limits(volume: DensityVolume, alpha: &[f32]) -> bool {
        volume.sizes()[1] < 4 || volume.size() < 256 || {
            let probe = alpha.chunks_exact(4).take(64);
            let count = probe.len();
            let uniform = probe
                .filter(|g| {
                    let a = g[0];
                    (a == 0.0 || a == 1.0) && g[1..].iter().all(|&b| a == b)
                })
                .count();
            uniform * 8 >= count
        }
    }

    fn sample_limit(
        &self,
        index: usize,
        out: &mut [f32],
        volume: DensityVolume,
        alpha: Option<&[f32]>,
    ) -> Result<(), SampleError> {
        out.fill(0.0);
        let ignored = if index == 0 { 1.0 } else { 0.0 };
        for (noise, frequency, amplitude) in &self.limits[index].octaves {
            if let Some(alpha) = alpha {
                noise.add_limit(
                    out,
                    volume,
                    self.xz_scale * frequency,
                    self.y_scale * frequency,
                    *amplitude,
                    alpha,
                    ignored,
                )?;
            } else {
                noise.add_to_volume(
                    out,
                    volume,
                    self.xz_scale * frequency,
                    self.y_scale * frequency,
                    *amplitude,
                )?;
            }
        }
        Ok(())
    }
}

impl DensitySampler for TerrainBlend {
    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        let alpha = self.alpha.sample_value(context, position)?;
        let [x, y, z] = position.map(f64::from);
        let limit = |index: usize| {
            let mut value = 0.0;
            for (noise, frequency, amplitude) in &self.limits[index].octaves {
                value += amplitude
                    * noise.get3(
                        x * self.xz_scale * frequency,
                        y * self.y_scale * frequency,
                        z * self.xz_scale * frequency,
                    );
            }
            value
        };
        if alpha == 0.0 {
            return Ok(limit(0));
        }
        if alpha == 1.0 {
            return Ok(limit(1));
        }
        Ok(selection::interpolate(alpha, limit(0), limit(1)))
    }
    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        check_exact_buffer(buffer, volume)?;
        self.alpha.sample_volume(context, buffer, volume)?;
        let selected = Self::use_sparse_limits(volume, buffer);
        context.with_buffer(volume.size(), |context, first| {
            self.sample_limit(0, first, volume, selected.then_some(&*buffer))?;
            context.with_buffer(volume.size(), |_, second| {
                self.sample_limit(1, second, volume, selected.then_some(&*buffer))?;
                for ((alpha, &a), &b) in buffer.iter_mut().zip(first.iter()).zip(second.iter()) {
                    *alpha = selection::interpolate(*alpha, a, b);
                }
                Ok(())
            })
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DistanceMetric {
    Euclidean,
    EuclideanSquared,
    Manhattan,
    Chebyshev,
}
impl DistanceMetric {
    pub fn compute2(self, x: f32, y: f32) -> f32 {
        match self {
            Self::Euclidean => ((x * x + y * y) as f64).sqrt() as f32,
            Self::EuclideanSquared => x * x + y * y,
            Self::Manhattan => x.abs() + y.abs(),
            Self::Chebyshev => arithmetic::java_max(x.abs(), y.abs()),
        }
    }
    pub fn compute3(self, x: f32, y: f32, z: f32) -> f32 {
        match self {
            Self::Euclidean => ((x * x + y * y + z * z) as f64).sqrt() as f32,
            Self::EuclideanSquared => x * x + y * y + z * z,
            Self::Manhattan => x.abs() + y.abs() + z.abs(),
            Self::Chebyshev => {
                arithmetic::java_max(arithmetic::java_max(x.abs(), y.abs()), z.abs())
            }
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct DistanceToPointSampler {
    pub point: [i32; 3],
    pub metric: DistanceMetric,
}
impl DensitySampler for DistanceToPointSampler {
    fn sample_value(&self, _: &mut SamplerContext, position: [i32; 3]) -> Result<f32, SampleError> {
        let delta: [f32; 3] =
            std::array::from_fn(|i| self.point[i].wrapping_sub(position[i]) as f32);
        Ok(self.metric.compute3(delta[0], delta[1], delta[2]))
    }
}
