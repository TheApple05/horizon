// Resolve a distant bank hidden by foreground geometry. Intersect in
// reciprocal view depth and reject samples that have no nearer occluder.
fn hidden_bank(start: vec3f, ray: vec3f, sky: f32) -> vec4f {
    let dim = vec2f(textureDimensions(bank_previous));
    let r = frame.projection*(frame.view*vec4f(ray,0.));
    if r.w<=.1 { return vec4f(0.); }
    let p = frame.projection*(frame.view*vec4f(start,1.));
    let bearing = r.xy/r.w;
    let vanishing = (bearing*vec2f(.5,-.5)+.5)*dim;
    let span = (p.xy-p.w*bearing)*vec2f(.5,-.5)*dim;
    var z = max(p.w+2.,min(125.,.66*frame.far));
    for(var i=0;i<4;i++) {
        let query = vanishing+span/z;
        let entry = bank_fetch(query,dim);
        let depth = bank_z(entry);
        if depth<max(18.,p.w+.4) {
            if i!=0 { break; }
            z = max(p.w+2.,.44*z);
            continue;
        }
        let hit = vanishing+span/depth;
        let delta = hit-(floor(query)+.5);
        if dot(delta,delta)<1.45 {
            let uv = hit/dim+frame.jitter*vec2f(.5,-.5);
            if !inside(vec3f(uv,1.)) { break; }
            let foreground = frame.view*vec4f(opaque_point(uv),1.);
            if -foreground.z>depth*.83 { break; }
            let distance_m = (depth-p.w)/r.w;
            let light = aerial(bank_light(entry),start,ray,distance_m,0.,sky,false);
            return vec4f(light,1.-smoothstep(29.,59.,f32(bank_age(entry))));
        }
        z = depth;
    }
    return vec4f(0.);
}
