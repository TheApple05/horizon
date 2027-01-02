override SHADOW_SAMPLES: i32 = 10;

fn visibility(position: vec3f, normal: vec3f, sky_value: f32) -> f32 {
    let fallback = smoothstep(.55,.96,sky_value);
    if frame.shadow_distance <= 0. { return fallback; }
    let bias = max(.007,frame.shadow_center_texel*.48);
    let coord = shadow_position(position + normal*bias + frame.light_direction*.011);
    let edge = max(abs(coord.x-.5),abs(coord.y-.5))*2.;
    if edge >= 1. || coord.z <= 0. || coord.z >= 1. { return fallback; }
    let radius = 1.6 / frame.shadow_resolution;
    var sum = 0.;
    var axis = vec2f(1.,0.);
    for(var i=0; i<24; i++) {
        if i>=SHADOW_SAMPLES { break; }
        let offset = axis * radius * sqrt((f32(i)+.5)/f32(SHADOW_SAMPLES));
        sum += textureSampleCompareLevel(shadow_map,shadow_sampler,coord.xy+offset,coord.z-.00008);
        axis = mat2x2f(-.73736888,.67549029,-.67549029,-.73736888)*axis;
    }
    return mix(sum/f32(SHADOW_SAMPLES),fallback,smoothstep(.9,1.,edge));
}
