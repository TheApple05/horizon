// Port of Riverlight's D65 display response. Keep colour ratios through the
// shoulder, and leave encoding for SDR or HDR to Horizon's output pass.
override EXPOSURE: f32 = 1.;
override COLOR_STRENGTH: f32 = 1.;

fn tonemap(input: TonemapInput) -> vec3f {
    let day = smoothstep(-.09,.12,frame.sun_direction.y);
    let a = select(.75,1.-day*(1.-.46*frame.rain),frame.dimension == 0);
    let exposure = EXPOSURE*select(1.48,mix(1.67,1.,day),frame.dimension == 0);
    let r = input.uv-.5;
    let rgb = clamp(input.color*(exposure*(1.-.184*dot(r,r))),vec3f(0.),vec3f(64000.));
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
    let light = max(vec3f(0.), ratios*(exposed/(exposed+reserve)));
    if frame.hdr != 0u { return light; }

    // Riverlight dithers after the sRGB transfer. Convert those codes back
    // to Horizon's SDR working space for the engine's final 1/2.2 encode.
    let high = 1.055*pow(light,vec3f(1./2.4))-.055;
    let code = select(12.92*light,high,light>vec3f(.0031308));
    let xy = vec2f(input.pixel.x,frame.resolution.y-input.pixel.y);
    let noise = fract(52.982*fract(dot(xy,vec2f(.06711056,.00583715))));
    return pow(saturate(code+(noise-.5)/255.),vec3f(2.2));
}
