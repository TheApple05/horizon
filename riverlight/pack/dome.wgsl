// Angais' cosine-convolved sky (Riverlight 1.0 lib/skylight.glsl).
// The six even moments are constant over the view for a given frame.
fn dome(n: vec3f) -> vec3f {
    let sun = frame.sun_direction.xz;
    let x = dot(n.xz,sun)*inverseSqrt(max(1.e-7,dot(sun,sun)));
    let y = n.y;
    let a = daylight[0].rgb+x*(daylight[1].rgb+x*daylight[3].rgb+y*daylight[5].rgb);
    let excess = daylight[0].rgb+daylight[4].rgb-daylight[2].rgb;
    let t = y*y;
    let p4 = .125*(3.+t*(35.*t-30.));
    return max(vec3f(0.),a+y*(daylight[2].rgb+y*daylight[4].rgb)-p4*excess);
}

fn directional_ambient(n: vec3f, forest: f32, access: f32) -> vec3f {
    let sky = sky_light();
    if frame.dimension!=0 { return sky*(.48+.52*(.52+.48*n.y)); }
    let day = smoothstep(-.09,.12,frame.sun_direction.y);
    let ground = vec3f(.18,.20,.118)*day+vec3f(.016,.018,.028);
    let bounce = sky*vec3f(.31,.36,.19)+vec3f(.101,.123,.062)*max(0.,frame.light_direction.y)*(1.-frame.rain);
    return (dome(n)+mix(ground,bounce,forest)*(.5-.5*n.y))*access;
}
