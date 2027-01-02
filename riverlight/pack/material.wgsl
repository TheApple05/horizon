override THIN_LEAF_LIGHT: f32 = 1.;
override HAND_LIGHT: bool = true;
override WINDOW_FRAMES: bool = true;
override CLOUD_SHADOWS: bool = true;
override LANTERN_GLARE: f32 = 1.;

fn cloud_visibility(position: vec3f) -> f32 {
    if !CLOUD_SHADOWS || frame.dimension != 0 { return 1.; }
    let l = frame.light_direction;
    let height = 510.-position.y-frame.camera_position.y;
    if height <= 0. { return 1.; }
    let uv = weather_uv(position.xz+l.xz*height/max(.05,l.y));
    return 1.-.58*smoothstep(.34,.65,cloud_field(uv).b+.24*frame.rain);
}

fn material(input: MaterialInput) -> Surface {
    let p = input.position;
    let pixel = max(length(dpdx(p)),length(dpdy(p)));
    let shade = visibility(p,input.normal,input.light.y)*cloud_visibility(p);
    if input.fluid==1u { return water(input,shade); }
    let blade = input.material==3u;
    var map = vec4f(.5,.5,1.,1.);
    // The indexed blade draw supplies procedural albedo, AO and roughness.
    var spec = vec4f(1.-input.displaced,.035,0.,0.);
    if !blade {
        map = block_normal_map(input.uv);
        spec = block_specular_map(input.uv);
    }

    let t = input.tangent.xyz;
    let b = cross(input.normal,t)*input.tangent.w;
    let xy = map.rg*2.-1.;
    let z = sqrt(max(.02,1.-dot(xy,xy)));
    var n = input.normal;
    if blade {
        n = normalize(n);
        if dot(n,p)>0. { n = -n; }
    }
    if !blade && USE_NORMALS && block_pbr_maps() { n = normalize(n*z+t*xy.x+b*xy.y); }
    var ao = input.ao*mix(1.,map.b,.62);
    var color = select(input.albedo.rgb,vec3f(1.),blade)*input.tint.rgb;
    var gloss = spec.r;
    if input.material==4u || input.material==5u {
        let stone = outcrop(input,pixel);
        color = mix(color,stone.color,.84);
        n = stone.normal;
        gloss = stone.gloss;
        ao = stone.ao*input.ao;
    }
    let plant = input.material>=1u && input.material<=3u;
    let wet = frame.wetness * smoothstep(.74,1.,input.light.y) * saturate(n.y+.25);
    let porosity = select(spec.b*255./64.,.35,spec.b>.25);
    color *= 1.-wet*(.1+.38*porosity);
    gloss = mix(gloss,.92,wet*(1.-.5*porosity));
    let v = normalize(-p);
    let l = frame.light_direction;
    let h = normalize(l+v+vec3f(.000001));
    let nl = dot(n,l);
    let nv = max(.001,dot(n,v));
    let nh = max(0.,dot(n,h));
    let a = max(.045,(1.-gloss)*(1.-gloss));
    let d = 1.+nh*nh*(a*a-1.);
    let ggx = a*a/max(.0000001,d*d);
    let k = .5*a;
    let mask = .25*max(0.,nl)/((nv*(1.-k)+k)*(max(0.,nl)*(1.-k)+k));
    let metal = spec.g>=230./255.;
    let f0 = select(vec3f(max(.025,spec.g)),color,metal);
    let fres = f0+(1.-f0)*pow(1.-saturate(dot(v,h)),5.);
    let back = select(0.,max(0.,-nl)*(.32+.5*pow(max(0.,dot(-v,l)),4.))*THIN_LEAF_LIGHT,plant);
    let diffuse = select(color,vec3f(0.),metal);
    let solar = direct_light()*shade*(diffuse*(max(0.,nl)+back) + fres*ggx*mask);
    let sky_irradiance = sky_light() * (.58+.42*n.y) * (input.light.y*input.light.y);
    let lamp = block_light_color(p);
    var torch = local_light(input.light.x) * mix(vec3f(1.),lamp.rgb,clamp(lamp.a,0.,1.));
    let cell = vec3i(floor(p+input.normal*.08+frame.camera_fraction))+vec3i(16);
    if all(cell>=vec3i(0)) && all(cell<vec3i(32)) && input.light.x>0. {
        let point = textureLoad(lamp_field,vec2i(cell.x,cell.y+32*cell.z),0);
        let blend = (1.-smoothstep(12.,16.,length(p))) * smoothstep(.002,.055,point.w);
        let lit = point.rgb / max(.001,point.w);
        torch = mix(torch,vec3f(local_light(input.light.x).r)*(.13+.87*lit),blend);
    }
    let held = select(vec3f(0.),input.colored_light,HAND_LIGHT);
    let ambient = diffuse*(sky_irradiance+torch+held+vec3f(.012))*ao;
    let glow = select(spec.a,0.,spec.a>=.999);
    let source = select(0.,input.emission,input.light_source_whole || max(color.r,max(color.b,color.g))>=input.light_source_threshold);
    let radiance = color*max(glow,source)*3.2*LANTERN_GLARE;
    let sheen = sky_light()*input.light.y*gloss*gloss*(f0+(1.-f0)*pow(1.-nv,5.));
    var alpha = select(input.albedo.a,1.,blade);
    var lit = ambient+solar+radiance+sheen;
    if input.material==6u && input.translucent {
        let q = fract(p + frame.camera_fraction);
        let plane = select(q.x,q.z,abs(input.normal.z)>abs(input.normal.x));
        let edge = vec2f(select(q.z,q.x,abs(input.normal.z)>abs(input.normal.x)),q.y);
        let pane = abs(abs(plane-.5)-.0625)<.001;
        if pane && WINDOW_FRAMES {
            let thickness = vec2f(.0205,.018);
            let gap = min(edge,1.-edge)-thickness;
            let width = max(.00001,pixel);
            let bar = 1.-smoothstep(-.5*width,.5*width,min(gap.x,gap.y));
            let local = p.xy+frame.camera_fraction.xy+vec2f(frame.camera_block.xy & vec2i(7));
            let stain = cloud_field(local*.125).b;
            let oxide = mix(vec3f(.038,.030,.023),vec3f(.155,.093,.041),stain*.65);
            let metal_color = oxide*(sky_irradiance+torch+direct_light()*max(0.,nl)*shade);
            lit = mix(lit,metal_color,bar);
            alpha = mix(alpha,1.,bar);
        }
    }
    set_surface(n,gloss,select(0.,1.,plant));
    return Surface(vec4f(lit,alpha));
}
