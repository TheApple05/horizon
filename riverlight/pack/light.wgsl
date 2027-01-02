// Riverlight daylight and moonlight. Scene values here and in the atmosphere
// are linear BT.709. The film pass is the sole display transform.
override SUN_INTENSITY: f32 = 1.;
override NIGHT_LIGHT: f32 = 1.;

fn direct_light() -> vec3f {
    if frame.dimension == -1 { return vec3f(0.); }
    if frame.dimension == 1 { return vec3f(.2,.17,.32); }
    let h = frame.sun_direction.y;
    let golden = 1. - smoothstep(.24, .64, h);
    let dawn = mix(vec3f(1.48,.46,.142), vec3f(2.07,1.25,.575), smoothstep(-.01,.175,h));
    let sun = mix(vec3f(1.65,1.53,1.34), dawn, golden) * smoothstep(-.015,.09,h);
    let phase = .63 + .37 * cos(f32(frame.moon_phase) * .78539816);
    let moon = vec3f(.047,.069,.116) * phase * smoothstep(.03,.25,-h) * NIGHT_LIGHT;
    return (sun * (1. + .28 * golden) * SUN_INTENSITY + moon) * (1. - frame.rain);
}

fn sky_light() -> vec3f {
    if frame.dimension == -1 { return vec3f(.205,.096,.069) + .4 * frame.fog_color; }
    if frame.dimension == 1 { return vec3f(.182,.139,.25); }
    let h = frame.sun_direction.y;
    let clear = mix(vec3f(.221,.228,.271), vec3f(.27,.368,.522), smoothstep(.24,.64,h));
    let ambient = mix(clear, vec3f(.269,.316,.36), frame.rain);
    let twilight = smoothstep(-.3,-.136,h) * (1. - smoothstep(-.075,.046,h));
    return mix(vec3f(.018,.027,.05) * NIGHT_LIGHT, ambient, .04+.96*smoothstep(-.09,.12,h))
        + vec3f(.047,.079,.137)*twilight*(1.-.52*frame.rain);
}

fn local_light(x: f32) -> vec3f {
    return mix(vec3f(1.,.44,.144),vec3f(1.,.59,.277),x) * (x*x*(.133 + 1.65*x*x));
}
