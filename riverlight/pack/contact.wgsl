// Angais, Riverlight 1.0 lib/contact.glsl. Each azimuth slice owns a
// cosine-weighted angular interval. Give any overlap to the nearest hit.
override CONTACT_SAMPLES: i32 = 8;
override INDIRECT_SAMPLES: i32 = 4;
override BOUNCED_LIGHT: bool = true;

struct Contact {
    span: vec2f,
    weight: f32,
    pixel: vec2i,
    travel: vec3f,
    normal: vec3f,
    id: u32,
    emission: f32,
}

fn contact_arc(c: f32, s: f32, limit: f32, rise: f32, run: f32, thickness: f32) -> vec2f {
    let h = vec2f(rise,rise-thickness);
    let inv = inverseSqrt(max(h*h+run*run,vec2f(1e-12)));
    let x = clamp(h*inv,vec2f(-1.),vec2f(1.));
    let cosine = c*x+s*run*inv;
    let arc = clamp(x*cosine+s*(limit-acos(x)),vec2f(0.),vec2f(max(0.,c+s*limit)));
    let valid = select(vec2f(0.),arc,cosine>vec2f(0.));
    return vec2f(valid.x,min(valid.x,valid.y));
}

fn contact_hit(pixel: vec2f, origin: vec3f, v: vec3f, n: vec3f, tangent: vec3f,
               c: f32, s: f32, limit: f32, footprint: f32) -> Contact {
    var hit: Contact;
    if any(pixel<vec2f(0.)) || any(pixel>=frame.resolution) { return hit; }
    let px = vec2i(pixel);
    let d = textureLoad(scene_depth,px,0);
    if d<=0. { return hit; }
    let uv = (vec2f(px)+.5)/frame.resolution-frame.jitter*vec2f(.5,-.5);
    let clip = vec4f(uv*vec2f(2.,-2.)+vec2f(-1.,1.),d,1.);
    let view = frame.projection_inverse*clip;
    let delta = view.xyz/view.w-origin;
    let r2 = dot(delta,delta);
    let incidence = dot(n,delta)*inverseSqrt(max(r2,.00000225));
    if r2>1.44 || r2<.00000225 || incidence<=.019 { return hit; }
    let mat = surface_at(px);
    if !mat.present { return hit; }
    let plant = (mat.id>=1u && mat.id<=3u) || (mat.id>=7u && mat.id<=9u);
    let width = select(.38,select(.034,.055,mat.id==1u),plant);
    let run = max(1.e-6,dot(delta,tangent));
    let span = contact_arc(c,s,limit,dot(delta,v),run,width+min(.045,1.3*footprint));
    let reach = 1.-smoothstep(.012,1.44,r2);
    let weight = reach*reach*smoothstep(.019,.102,incidence)*select(1.,.79,plant);
    return Contact(span,weight,px,delta,mat.normal,mat.id,mat.emission);
}

fn return_light(h: Contact, p: vec3f, sky: vec3f, sun: vec3f) -> vec3f {
    let delta = (frame.view_inverse*vec4f(h.travel,0.)).xyz;
    let n = h.normal;
    let thin = (h.id>=1u && h.id<=3u) || (h.id>=7u && h.id<=9u);
    let gate = select(smoothstep(-.02,.22,-dot(normalize(delta),n)),.62,thin);
    if gate<.001 { return vec3f(0.); }
    let sender = albedo_at(h.pixel);
    if !sender.present { return vec3f(0.); }
    let q = p+delta;
    let l = frame.light_direction;
    let nl = dot(n,l);
    let incidence = max(nl,select(0.,-.41*nl,thin));
    var visibility = 0.;
    if incidence>0. && sender.light.y>.4 && frame.dimension==0 && frame.has_shadow!=0u {
        let uvz = shadow_position(q+n*(sign(nl)*.024)+.009*l);
        visibility = 1.;
        if all(abs(uvz-.5)<vec3f(.499)) {
            visibility = textureSampleCompareLevel(shadow_map,shadow_sampler,uvz.xy,uvz.z);
        }
    }
    let hemi = .52+.48*n.y;
    var fill = sky*(.48+.52*hemi);
    if frame.dimension==0 {
        let ground = vec3f(.18,.20,.118)*smoothstep(-.09,.12,frame.sun_direction.y)+vec3f(.016,.018,.028);
        let openness = sender.light.y*sender.light.y;
        fill = mix(ground,sky,hemi)*openness*(.6+.4*openness);
    }
    let local = local_light(sender.light.x);
    let incoming = fill+sun*incidence*visibility+local;
    let fixture = h.id>=20u && h.id<=22u;
    let emission = h.emission*3.85*select(1.,smoothstep(11.,14.6,length(p)),fixture);
    return gate*sender.albedo*(sender.ao*incoming+emission);
}

fn nearby(p: vec3f, face: vec3f, pixel: vec2f) -> vec4f {
    let z = length(p);
    let clear = vec4f(0.,0.,0.,1.);
    if CONTACT_SAMPLES==0 || z>58. || z<.01 { return clear; }
    let origin = (frame.view*vec4f(p,0.)).xyz;
    let v = -origin/z;
    let n = (frame.view*vec4f(face,0.)).xyz;
    let facing = dot(n,v);
    if facing<=-.18 { return clear; }
    let c = max(facing,.001);
    let sides = max(1,CONTACT_SAMPLES/2);
    let step_angle = 6.28318530718/f32(sides);
    var spin = vec2f(cos(step_angle),sin(step_angle));
    let turn = mat2x2f(spin,vec2f(-spin.y,spin.x));
    let screen = vec2f(pixel.x,frame.resolution.y-pixel.y);
    let pattern = mat2x2f(.06711056,.00583715,.00583715,.06711056)*screen;
    var shift = fract(52.982*fract(pattern));
    if any(frame.jitter!=vec2f(0.)) {
        shift = fract(shift+f32(frame.frame_index&7u)*vec2f(.125,.625));
    }
    var radial = vec2f(cos(shift.x*step_angle),sin(shift.x*step_angle));
    let transport = vec3f(v.xy/(1.+v.z),1.);
    let footprint = max(1.e-5,-2.*origin.z/(frame.resolution.y*abs(frame.projection[1].y)));
    let sun = direct_light()*cloud_visibility(p);
    let sky = sky_light();
    var sum = 0.;
    var covered = 0.;
    var incident = vec3f(0.);
    for(var i=0;i<8;i++) {
        if i>=sides { break; }
        let t = vec3f(radial,0.)-transport*dot(radial,v.xy);
        let s = dot(n,t);
        let limit = acos(clamp(-s*inverseSqrt(c*c+s*s),-1.,1.));
        sum += max(0.,c+s*limit);
        let dir = t.xy-v.xy*(t.z/max(.001,v.z));
        let projection = max(1.e-5,length(dir));
        let ray = vec2f(1.,-1.)*dir/projection;
        let rho = min(projection/footprint,190.);
        let a = 1.40+rho*(.009+.046*shift.y);
        let j = fract(shift.y+.466);
        let b = 2.4+rho*(.103+.50*j*j);
        let near_hit = contact_hit(pixel+ray*a,origin,v,n,t,c,s,limit,footprint);
        let far_hit = contact_hit(pixel+ray*b,origin,v,n,t,c,s,limit,footprint);
        let overlap = max(0.,min(near_hit.span.x,far_hit.span.x)-max(near_hit.span.y,far_hit.span.y));
        let u = (near_hit.span.x-near_hit.span.y)*near_hit.weight;
        let area = (far_hit.span.x-far_hit.span.y)*far_hit.weight;
        let w = max(0.,area-overlap*min(near_hit.weight,far_hit.weight));
        covered += u+w;
        if BOUNCED_LIGHT && u+w>.001 {
            if CONTACT_SAMPLES>=12 {
                if u>.001 { incident+=u*return_light(near_hit,p,sky,sun); }
                if w>.001 { incident+=w*return_light(far_hit,p,sky,sun); }
            } else if u>=w {
                incident+=(u+w)*return_light(near_hit,p,sky,sun);
            } else {
                incident+=(u+w)*return_light(far_hit,p,sky,sun);
            }
        }
        radial = turn*radial;
        shift.y = fract(shift.y+.61803398875);
    }
    let norm = (1.-smoothstep(21.,58.,z))*smoothstep(-.18,.04,facing)/max(sum,.00001);
    return vec4f(incident*norm,saturate(1.-covered*norm));
}
