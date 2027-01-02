override RELIEF_STEPS: i32 = 6;
override RELIEF_SCALE: f32 = 1.;
override USE_NORMALS: bool = true;

struct Rock {
    color: vec3f,
    normal: vec3f,
    ao: f32,
    gloss: f32,
}

fn tile_uv(origin: vec2f, q: vec2f, level: f32) -> vec2f {
    let side = 768.*exp2(-level);
    let offset = select(vec2f(0.),vec2f(784.,768.-2.*side+8.*(level-1.)),level>=1.);
    return (origin+offset+4.+fract(q)*side)/vec2f(3552.,3264.);
}

// The padding and secondary mip strip belong to each rock sheet, so never
// filter the whole atlas as a single sprite.
fn outcrop(input: MaterialInput, pixel: f32) -> Rock {
    let p = input.position + frame.camera_position;
    let n = input.normal;
    let u = select(vec3f(1.,0.,0.),vec3f(0.,0.,1.),abs(n.x)>abs(n.z));
    let v = select(vec3f(0.,-1.,0.),vec3f(0.,0.,-1.),abs(n.y)>.67);
    let axis = select(u,vec3f(1.,0.,0.),abs(n.y)>.67);
    let gravel = input.material == 5u;
    let origin = select(vec2f(0.,2448.), vec2f(2368.,816.),gravel);
    let dimensions = select(vec2f(3.25,.1),vec2f(1.49,.018),gravel);
    let planar = vec2f(dot(p,axis),dot(p,v));
    let lod = clamp(log2(max(.00001,pixel)*768./dimensions.x)-.55,0.,6.);
    let m = floor(lod);
    var q = planar/dimensions.x;
    if RELIEF_STEPS>0 && lod<3. {
        let view = normalize(input.position);
        let scale = dimensions.y*RELIEF_SCALE*(1.-smoothstep(1.5,3.,lod));
        let travel = vec2f(dot(view,axis),dot(view,v))*scale/(dimensions.x*max(.29,-dot(view,n)));
        var last = 1.;
        for(var i=1; i<=RELIEF_STEPS; i++) {
            let z = f32(i)/f32(RELIEF_STEPS);
            let height = textureSampleLevel(rl_strata,rl_strata_sampler,tile_uv(origin,q+travel*z,m),0.).a;
            let diff = 1.-z-height;
            if diff<=0. {
                q += travel*(z+diff/(max(.00001,last-diff)*f32(RELIEF_STEPS)));
                break;
            }
            last = diff;
        }
    }
    let a = tile_uv(origin,q,m);
    let b = tile_uv(origin,q,min(m+1.,6.));
    let paint = mix(textureSampleLevel(rl_strata,rl_strata_sampler,a,0.),textureSampleLevel(rl_strata,rl_strata_sampler,b,0.),fract(lod));
    let micro = mix(textureSampleLevel(rl_strata_n,rl_strata_n_sampler,a,0.),textureSampleLevel(rl_strata_n,rl_strata_n_sampler,b,0.),fract(lod));
    let chip = textureSampleLevel(rl_crag,rl_crag_sampler,(vec2f(2.)+fract(planar/5.12)*1024.)/vec2f(1552.,1600.),0.);
    let xy = micro.xy*2.-1.+(chip.xy-.5)*.32*(1.-smoothstep(.002,.025,pixel));
    let gradient = (axis*xy.x+v*xy.y)*inverseSqrt(max(.18,1.-dot(xy,xy)));
    let mapped = normalize(n+gradient-n*dot(n,gradient));
    return Rock(pow(paint.rgb,vec3f(2.2)),select(n,mapped,USE_NORMALS),micro.b,micro.a);
}
