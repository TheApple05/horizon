// Cache the visible contribution of the local fixtures per receiving cell.
// A 32x32 slice of the volume occupies 32 adjacent rows.
fn solid(cell: vec3i) -> bool {
    let key = u32(cell.x+32*(cell.y+32*cell.z));
    return (light_cells[key>>3u]&(1u<<(key&7u)))!=0u;
}

fn open_segment(origin: vec3i, delta: vec3i) -> bool {
    let d = vec3f(delta);
    let step_dir = sign(delta);
    let step_t = 1./max(abs(d),vec3f(.00001));
    var next = .5*step_t;
    var cell = origin;
    for(var i=0;i<25;i++) {
        let t = min(next.x,min(next.y,next.z));
        let axes = next<=vec3f(t+.00001);
        cell += select(vec3i(0),step_dir,axes);
        if all(cell==origin+delta) { return true; }
        if solid(cell) { return false; }
        next += select(vec3f(0.),step_t,axes);
    }
    return false;
}

fn compute(input: ComputeInput) {
    let c = vec3i(input.cell);
    let address = vec2i(c.x,c.y+c.z*32);
    // Every DDA segment stays within the local volume. Its contribution
    // is identical when all occupancy and fixture type bits match.
    if fixtures[64]==0u {
        textureStore(lamp_field,address,textureLoad(lamp_field_previous,address,0));
        return;
    }
    let origin = c;
    let count = min(63u,fixtures[0]);
    if count==0u || solid(origin) {
        textureStore(lamp_field,address,vec4f(0.));
        return;
    }
    var sum = vec3f(0.);
    var potential = 0.;
    for(var j=0u;j<63u;j++) {
        if j>=count { break; }
        let key = fixtures[1u+j];
        let pos = vec3i(i32(key&31u),i32((key>>5u)&31u),i32((key>>10u)&31u));
        let d = pos-c;
        let r2 = dot(vec3f(d),vec3f(d));
        if r2>196. { continue; }
        let weight = (1.-smoothstep(49.,196.,r2))/(1.+r2);
        potential += weight;
        if r2>1. && !open_segment(origin,d) { continue; }
        let kind = key>>15u;
        var light = vec3f(1.,.45,.16);
        if kind==2u { light = vec3f(.2,.7,1.); }
        if kind==3u { light = vec3f(.65,.9,1.); }
        sum += weight*light;
    }
    textureStore(lamp_field,address,vec4f(sum,potential));
}
