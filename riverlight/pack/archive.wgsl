override MS_WATER_QUALITY: i32 = 1;

fn save_bank(dst: vec2i, dim: vec2f) -> vec4u {
    if frame.eye_in!=0u || frame.dimension!=0 || MS_WATER_QUALITY<1 { return vec4u(0u); }
    if all(dst==vec2i(0)) {
        return vec4u(round(vec4f(frame.day_time*24000.,frame.rain*65535.,frame.night_vision*65535.,1.)));
    }
    let uv = (vec2f(dst)+.5)/dim;
    let texel = clamp(vec2i((uv+frame.jitter*vec2f(.5,-.5))*frame.resolution),vec2i(0),vec2i(frame.resolution)-1);
    let d = textureLoad(scene_depth,texel,0);
    if d<=0. { return vec4u(0u); }
    let point = frame.projection_inverse*vec4f(uv*vec2f(2.,-2.)+vec2f(-1.,1.),d,1.);
    let z = -point.z/max(point.w,1.e-7);
    let solid = surface_at(texel);
    let limit = select(24.,42.,solid.data>.99);
    if solid.present && z>=limit && z<682. {
        let c = clamp(textureLoad(scene_color,texel,0).rgb,vec3f(0.),vec3f(65504.));
        let code = vec3u(round(1023.*sqrt(c/(c+1.))));
        return vec4u((code<<vec3u(6u))+vec3u(32u,32u,bank_clock()),u32(round(z*96.)));
    }
    if frame.frame_index<2u || frame.delta_time>.22 || dot(frame.camera_motion,frame.camera_motion)>4. {
        return vec4u(0u);
    }
    let state = textureLoad(bank_previous,vec2i(0),0);
    let dt = abs(frame.day_time*24000.-f32(state.x));
    if state.w==0u || min(dt,24000.-dt)>8. || abs(f32(state.y)/65535.-frame.rain)>.08
        || abs(f32(state.z)/65535.-frame.night_vision)>.08 { return vec4u(0u); }
    let world = frame.view_inverse*vec4f(point.xyz/(-point.z),0.);
    let r = frame.previous_view_projection*world;
    if r.w<=.1 { return vec4u(0u); }
    let p = frame.previous_view_projection*vec4f(frame.camera_motion,1.);
    let bearing = r.xy/r.w;
    let sky = (bearing*vec2f(.5,-.5)+.5)*dim;
    let span = (p.xy-p.w*bearing)*vec2f(.5,-.5)*dim;
    let old = sky+span/min(125.,frame.far*.66);
    var entry = bank_fetch(old,dim);
    if entry.w==0u { return vec4u(0u); }
    let goal = sky+span/bank_z(entry);
    let near_sample = floor(goal-bank_offset(entry))+.5;
    if any(floor(near_sample)!=floor(old)) { entry=bank_fetch(near_sample,dim); }
    if entry.w==0u || bank_age(entry)>=60u { return vec4u(0u); }
    let old_z = bank_z(entry);
    let new_z = (old_z-p.w)/r.w;
    if new_z<max(18.,z*1.12) || new_z>=682. { return vec4u(0u); }
    let residual = near_sample+bank_offset(entry)-(sky+span/old_z);
    if dot(residual,residual)>1.30 { return vec4u(0u); }
    let shift = vec2u(clamp(round(residual*62.)+32.,vec2f(0.),vec2f(63.)));
    return vec4u((entry.rg&vec2u(0xffc0u))+shift,entry.b,u32(round(new_z*96.)));
}

fn compute(input: ComputeInput) {
    if !input.in_bounds { return; }
    let size = textureDimensions(bank);
    if any(input.cell.xy>=size) { return; }
    let dst = vec2i(input.cell.xy);
    textureStore(bank,dst,save_bank(dst,vec2f(size)));
}
