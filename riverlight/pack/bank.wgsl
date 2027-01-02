// The original hidden bank uses one 16-bit integer per channel. Use an
// integer target so that the residuals and clock survive storage exactly.
fn bank_clock() -> u32 {
    return u32(floor(frame.time*8.)) & 63u;
}

fn bank_age(entry: vec4u) -> u32 {
    return (bank_clock()-entry.b)&63u;
}

fn bank_fetch(pixel: vec2f, dim: vec2f) -> vec4u {
    if any(pixel<vec2f(0.)) || any(pixel>=dim) || all(pixel<vec2f(1.)) { return vec4u(0u); }
    return textureLoad(bank_previous,vec2i(pixel),0);
}

fn bank_z(entry: vec4u) -> f32 {
    return f32(entry.w)/96.;
}

fn bank_offset(entry: vec4u) -> vec2f {
    return (vec2f(entry.xy&vec2u(63u))-32.)/62.;
}

fn bank_light(entry: vec4u) -> vec3f {
    let c = vec3f(entry.rgb>>vec3u(6u))/1023.;
    return min(vec3f(128.),(c*c)/max(vec3f(.0001),1.-c*c));
}
