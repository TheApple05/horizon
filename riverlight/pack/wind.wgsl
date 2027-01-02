override WIND_SPEED: f32 = 1.;
override BLADE_DENSITY: f32 = .75;

fn vertex(input: VertexInput) -> vec3f {
    let p = input.position;
    if input.material == 0u || input.material > 3u { return p; }
    if input.material==3u {
        // Collapse a whole blade, including both back and front quads.
        // The same quantized rank is present at all four corners.
        let rank = (floor(input.uv.x*128.)+.5)/128.;
        if rank*3. > BLADE_DENSITY { return vec3f(0.,-4096.,0.); }
    }
    let relative = p + frame.camera_fraction + vec3f(frame.camera_block & vec3i(4095));
    let clock = frame.time * WIND_SPEED;
    let phase = dot(relative.xz,vec2f(.55,.56));
    let gust = sin(phase - clock*2.2) + .32*sin(2.73*phase - clock*3.4);
    let flutter = sin(phase*6.72 + relative.y*1.9 - clock*5.8);
    let force = (1.+frame.rain*.62) * smoothstep(.05,.9,input.light.y);
    const wind = vec2f(.69,.72);
    if input.material == 1u {
        let sway = (.021*gust + .007*flutter) * force;
        return p + vec3f(wind.x*sway,.005*flutter*force,wind.y*sway);
    }
    let u = saturate(1.-input.uv.y);
    let blade = input.material == 3u;
    let stiffness = select(.065,.031,blade);
    let bend = (gust+.25*flutter) * force * u*u * stiffness;
    let droop = bend*bend*select(.75,2.4,blade) + .013*frame.rain*u*u;
    return p + vec3f(wind.x*bend,-droop,wind.y*bend);
}
