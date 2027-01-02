// Port of Riverlight's D65 display response. Keep colour ratios through the
// shoulder, and leave encoding for SDR or HDR to Horizon's output pass.
override EXPOSURE: f32 = 1.;
override COLOR_STRENGTH: f32 = 1.;
override SHARPEN: f32 = .28;

fn tonemap(input: TonemapInput) -> vec3f {
    let t = 1. / vec2f(textureDimensions(previous));
    let left = textureSampleLevel(previous, linear_sampler, input.uv-vec2f(t.x,0.), 0.).rgb;
    let right = textureSampleLevel(previous, linear_sampler, input.uv+vec2f(t.x,0.), 0.).rgb;
    let top = textureSampleLevel(previous, linear_sampler, input.uv-vec2f(0.,t.y), 0.).rgb;
    let bottom = textureSampleLevel(previous, linear_sampler, input.uv+vec2f(0.,t.y), 0.).rgb;
    let residual = input.color - .25*(left+right+top+bottom);
    let sharp = input.color + SHARPEN * clamp(residual, -.4*input.color, .4*input.color);
    // Limit the input, not the output, before the polynomial so that
    // saturated half floats do not produce inf/inf in the display curve.
    let rgb = clamp(sharp * EXPOSURE, vec3f(0.),vec3f(64000.));
    let a = select(.75, 1.-smoothstep(-.09,.12,frame.sun_direction.y)*(1.-.46*frame.rain), frame.dimension == 0);
    let y = dot(rgb, vec3f(.2126,.7152,.0722));
    let hi = max(rgb.r, max(rgb.g,rgb.b));
    let lo = min(rgb.r, min(rgb.g,rgb.b));
    var gain = COLOR_STRENGTH * (1.055-.055*a);
    let reach = gain * (y-lo) / max(y,1.e-8);
    let excess = max(0., reach-.92);
    gain *= 1.-excess*excess / max(1.e-8, reach*(excess+.08));
    let x = y + gain*(hi-y);
    let chroma = 1. / (1.+.035*x*x*(1.+x));
    let ratios = 1.+(rgb-hi)*(gain*chroma/max(x,1.e-8));
    let exposed = x*(.10+.91*a+x*(34.+109.*x*x));
    let reserve = 1.+x*(17.5+10.*a+x*(16.+5.*x));
    return max(vec3f(0.), ratios*(exposed/(exposed+reserve)));
}
