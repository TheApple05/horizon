// Biome families from Riverlight's depthtransfer.glsl. The forward interface
// uses the block tint, while a submerged camera needs the biome at the eye.
fn submerged_tint() -> vec3f {
    let colors = array<vec3f,10>(
        vec3f(63,118,228),vec3f(97,123,100),vec3f(58,122,106),
        vec3f(57,56,201),vec3f(61,87,214),vec3f(67,213,238),
        vec3f(69,173,242),vec3f(14,78,207),vec3f(93,183,239),vec3f(118,136,157));
    return colors[min(9u,frame.biome_key)]/255.;
}

fn immersed(color: vec3f, p: vec3f, dist: f32, surface_hit: bool) -> vec3f {
    let sky = saturate(frame.eye_light_smooth.y);
    let access = smoothstep(.015,.73,sky);
    let levels = round(frame.eye_light.y*15.);
    let depth = select(max(.002,max(1.,15.-levels)-frame.camera_fraction.y-1./9.),p.y,surface_hit && p.y>0.);
    let column = select(max(0.,depth-p.y),0.,surface_hit);
    var m = water_medium(submerged_tint(),saturate(sky+depth*access/15.),0.,access);
    m.extinction *= 1.-.70*frame.night_vision;
    m.scatter *= 1.-.70*frame.night_vision;
    m.local += local_light(frame.eye_light.x)*.32+vec3f(.08,.15,.16)*frame.night_vision;
    return water_path(color,m,min(dist,256.),depth,column,p/dist);
}

fn post(input: PostInput) -> vec4f {
    let jitter = frame.jitter*vec2f(.5,-.5);
    let p = view_position(input.uv-jitter,max(.0000001,input.depth));
    let dist = max(.001,length(p));
    if input.depth<=0. && frame.eye_in==0u {
        if frame.dimension==0 { return vec4f(lower_sky(input.color.rgb,p/dist),1.); }
        return input.color;
    }
    var color = input.color.rgb;
    let s = surface_at(vec2i(input.uv*frame.resolution));
    if s.present && dist<96. {
        let contact = nearby(p,s.normal,input.uv*frame.resolution);
        let surface = albedo_at(vec2i(input.uv*frame.resolution));
        let diffuse = surface.albedo*surface.ao;
        color *= mix(contact.a,1.,s.emission);
        color += diffuse*contact.rgb;
        if BOUNCED_LIGHT && INDIRECT_SAMPLES>0 {
            // The light-view albedo and emitter normals used by Iris are
            // unavailable here. Use a separate screen-space far annulus.
            var bounce = vec3f(0.);
            var axis = vec2f(1.,0.);
            for(var i=0;i<16;i++) {
                if i>=INDIRECT_SAMPLES { break; }
                let radius = sqrt(mix(1.44,16.,(f32(i)+.5)/f32(max(1,INDIRECT_SAMPLES))));
                let uv = input.uv+radius*axis*(.5*abs(frame.projection[1].y)*frame.resolution.y/dist)/frame.resolution;
                axis = mat2x2f(-.73736888,.67549029,-.67549029,-.73736888)*axis;
                if any(uv<=vec2f(0.)) || any(uv>=vec2f(1.)) { continue; }
                let depth = depth_at(uv);
                if depth<=0. { continue; }
                let delta = view_position(uv-jitter,depth)-p;
                let r2 = dot(delta,delta);
                if r2<=1.44 || r2>36. { continue; }
                let dir = delta*inverseSqrt(r2);
                let receiver = max(0.,dot(s.normal,dir));
                if receiver<=0. { continue; }
                let hit = surface_at(vec2i(uv*frame.resolution));
                if !hit.present { continue; }
                let sender = max(0.,-dot(hit.normal,dir));
                let incoming = textureLoad(scene_color,vec2i(uv*frame.resolution),0).rgb;
                bounce += min(incoming,vec3f(3.))*(receiver*sender/(1.+r2));
            }
            color += diffuse*bounce*(.48/f32(max(1,INDIRECT_SAMPLES)));
        }
    }
    if frame.eye_in == 1u {
        let front = translucent_surface_at(vec2i(input.uv*frame.resolution));
        let interface_hit = front.present && abs(front.data-.5)<.01;
        return vec4f(immersed(color,p,dist,interface_hit),1.);
    }
    let pattern = fract(dot(input.uv*frame.resolution,vec2f(.06711056,.00583715)));
    let seed = fract(52.982*pattern+.375*f32(frame.frame_index&7u));
    return vec4f(aerial(color,vec3f(0.),p/dist,dist,seed,frame.eye_light_smooth.y,true),1.);
}
