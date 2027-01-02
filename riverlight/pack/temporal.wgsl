override TEMPORAL_AA: bool = true;

fn post(input: PostInput) -> vec4f {
    let p = view_position(input.uv,max(.0000001,input.depth));
    let distance_m = min(64000.,length(p));
    let current = vec4f(input.color.rgb,distance_m);
    if !TEMPORAL_AA || frame.delta_time<=0. || input.depth<=0. { return current; }
    let last = frame.previous_view_projection * vec4f(p+frame.camera_motion,1.);
    let uv = (last.xy/max(last.w,.00001)+frame.previous_jitter)*vec2f(.5,-.5)+.5;
    if last.w<=0. || any(uv<=vec2f(0.)) || any(uv>=vec2f(1.)) { return current; }
    let history = textureSampleLevel(river_history_previous,linear_sampler,uv,0.);
    let error = abs(history.a-length(p+frame.camera_motion));
    if error > max(.05,.015*distance_m) { return current; }
    var lo = current.rgb;
    var hi = lo;
    for(var y=-1;y<=1;y++) {
        for(var x=-1;x<=1;x++) {
            let q = input.uv + vec2f(f32(x),f32(y))/frame.resolution;
            let c = textureSampleLevel(previous,linear_sampler,q,0.).rgb;
            lo=min(lo,c);
            hi=max(hi,c);
        }
    }
    let movement = length(uv-input.uv);
    let weight = mix(.88,.48,smoothstep(0.,.04,movement));
    return vec4f(mix(current.rgb,clamp(history.rgb,lo,hi),weight),distance_m);
}
