override BLOOM_STRENGTH: f32 = .055;

fn post(input: PostInput) -> vec4f {
    let radiance = textureSampleLevel(river_history,linear_sampler,input.uv,0.).rgb;
    if BLOOM_STRENGTH<=0. { return vec4f(radiance,1.); }
    var glow = vec3f(0.);
    var axis = vec2f(1.,0.);
    for(var j=0;j<12;j++) {
        let radius = exp2(.32*f32(j));
        let neighbor = input.uv + axis*radius/frame.resolution;
        let source = textureSampleLevel(river_history,linear_sampler,neighbor,0.).rgb;
        glow += min(vec3f(32.),max(vec3f(0.),source-.85));
        axis=mat2x2f(-.73736888,.67549029,-.67549029,-.73736888)*axis;
    }
    return vec4f(radiance + glow*(BLOOM_STRENGTH/12.),1.);
}
