override AIR_SAMPLES: i32 = 8;
override CONTACT_SAMPLES: i32 = 8;
override INDIRECT_SAMPLES: i32 = 4;
override BOUNCED_LIGHT: bool = true;

fn post(input: PostInput) -> vec4f {
    if input.depth <= 0. && frame.eye_in==0u { return input.color; }
    let p = view_position(input.uv,max(.0000001,input.depth));
    let dist = max(.001,length(p));
    let sky = sky_light();
    var color = input.color.rgb;
    let s = surface_at(vec2i(input.uv*frame.resolution));
    if s.present && dist<96. {
        var bounce = vec3f(0.);
        var contact = 0.;
        var axis = vec2f(1.,0.);
        let count = max(CONTACT_SAMPLES,select(0,INDIRECT_SAMPLES,BOUNCED_LIGHT));
        for(var i=0;i<count;i++) {
            let radius = min(64.,.48*frame.resolution.y/dist)*sqrt((f32(i)+.25)/f32(count));
            let uv = input.uv+radius*axis/frame.resolution;
            axis = mat2x2f(-.73736888,.67549029,-.67549029,-.73736888)*axis;
            let dir = view_position(uv,max(depth_at(uv),.0000001))-p;
            let r = length(dir);
            let facing = max(0.,dot(s.normal,dir)/max(.0001,r)-.08);
            if i<CONTACT_SAMPLES {
                contact += facing*(1.-smoothstep(.06,.86,r));
            }
            if BOUNCED_LIGHT && i<INDIRECT_SAMPLES {
                let incoming = textureSampleLevel(scene_color,linear_sampler,uv,0.).rgb;
                bounce += min(incoming,vec3f(3.))*(facing/(1.+r*r));
            }
        }
        color *= 1.-.78*contact/max(1.,f32(CONTACT_SAMPLES));
        color += bounce*sqrt(max(vec3f(0.),color))*(.48/max(1.,f32(INDIRECT_SAMPLES)));
    }
    if frame.eye_in == 1u {
        let trans = exp(-vec3f(.278,.134,.129)*dist);
        return vec4f(color*trans+(1.-trans)*sky*vec3f(.068,.21,.28),1.);
    }
    let density = select(.0017+.0068*frame.rain,.028,frame.dimension==-1);
    let fog = max(1.-exp(-dist*density),smoothstep(frame.fog_render.x,frame.fog_render.y,max(length(p.xz),abs(p.y))));
    let ray = p/dist;
    let forward = pow(max(0.,dot(ray,frame.light_direction)),8.);
    var sun = 0.;
    if AIR_SAMPLES>0 && frame.dimension==0 {
        for(var k=0;k<AIR_SAMPLES;k++) {
            let q = shadow_position(p*((f32(k)+.5)/f32(AIR_SAMPLES)));
            if all(q>vec3f(0.)) && all(q<vec3f(1.)) {
                sun += textureSampleCompareLevel(shadow_map,shadow_sampler,q.xy,q.z-.0001);
            }
        }
        sun /= f32(AIR_SAMPLES);
    }
    let haze = frame.fog_color+direct_light()*sun*(.035+.25*forward);
    return vec4f(mix(color,haze,fog),1.);
}
