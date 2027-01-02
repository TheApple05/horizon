// Riverlight finish.fsh. Levels 2 through 6 receive four rotated taps each.
// Horizon measures UV from the top left, so the vertical offsets are flipped.
override SHARPEN: f32 = .28;
override BLOOM_STRENGTH: f32 = .055;

fn glow_at(level: texture_2d<f32>, uv: vec2f, radius: vec2f) -> vec3f {
    let a = radius*vec2f(-.82,-.48);
    let b = radius*vec2f(.48,-.82);
    let c = .25*(textureSampleLevel(level,linear_sampler,uv+a,0.).rgb
               + textureSampleLevel(level,linear_sampler,uv+b,0.).rgb
               + textureSampleLevel(level,linear_sampler,uv-a,0.).rgb
               + textureSampleLevel(level,linear_sampler,uv-b,0.).rgb);
    return c*smoothstep(.24,1.35,dot(c,vec3f(.2126,.7152,.0722)));
}

fn post(input: PostInput) -> vec4f {
    let uv = input.uv;
    let c = textureSampleLevel(river_history,linear_sampler,uv,0.).rgb;
    let low = textureSampleLevel(film_level_1,linear_sampler,uv,0.).rgb;
    let sharp = c+clamp((c-low)*SHARPEN,-.22*c,.25*c);
    if BLOOM_STRENGTH<=0. { return vec4f(sharp,1.); }
    let t = 1./frame.resolution;
    let glow = glow_at(film_level_2,uv,2.*t)
             + glow_at(film_level_3,uv,4.*t)
             + glow_at(film_level_4,uv,8.*t)
             + glow_at(film_level_5,uv,16.*t)
             + glow_at(film_level_6,uv,32.*t);
    return vec4f(sharp + glow*(BLOOM_STRENGTH*.2),1.);
}
