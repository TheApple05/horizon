override WIND_SPEED: f32 = 1.;
override BLADE_DENSITY: f32 = .75;

fn vertex(input: VertexInput) -> vec3f {
    let p = input.position;
    // The instanced blade pass bends the complete arc in its shared
    // camera and shadow vertex function.
    if input.material!=1u && input.material!=2u && input.material!=7u && input.material!=9u { return p; }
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
    let u = saturate(1.-input.uv.y+select(0.,1.,input.material==7u));
    let bend = (gust+.25*flutter) * force * u*u * .065;
    let droop = bend*bend*.75 + .013*frame.rain*u*u;
    return p + vec3f(wind.x*bend,-droop,wind.y*bend);
}
