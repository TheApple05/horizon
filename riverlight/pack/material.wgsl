override THIN_LEAF_LIGHT: f32 = 1.;
override HAND_LIGHT: bool = true;
override WINDOW_FRAMES: bool = true;
override LANTERN_GLARE: f32 = 1.;

fn material(input: MaterialInput) -> Surface {
    let p = input.position;
    let pixel = max(length(dpdx(p)),length(dpdy(p)));
    let blade_span = fwidth(input.uv.y);
    let plant = (input.material>=1u && input.material<=3u) || (input.material>=7u && input.material<=9u);
    let mat=input.material;
    let rock=mat==4u || (mat>=36u && mat<=38u);
    let soil=mat==5u || mat==10u || mat==11u || (mat>=29u && mat<=31u);
    var base=input.normal;
    var bed=0.;
    var cliff=0.;
    var substrate=select(0.,1.,soil);
    var deposits=vec2f(0.);
    if (rock || soil) && input.fluid==0u {
        let field=ground_sample(p,substrate);
        let agreement=dot(field.normal,input.normal);
        // Keep unsupported overhangs from folding through a bank.
        let softness=.86*smoothstep(.04,.52,agreement);
        base=normalize(mix(input.normal,field.normal,softness));
        substrate=field.substrate;
        cliff=field.cliff;
        deposits=field.deposits;
        bed=smoothstep(.625,.992,deposits.y);
    }
    let shade = visibility(p,base,input.light.y,plant,input.fluid==1u)*cloud_visibility(p);
    if input.fluid==1u { return water(input,shade); }
    let lamp = block_light_color(p);
    var torch = local_light(input.light.x) * mix(vec3f(1.),lamp.rgb,clamp(lamp.a,0.,1.));
    let cell = vec3i(floor(p+input.normal*.08+frame.camera_fraction))+vec3i(16);
    if all(cell>=vec3i(0)) && all(cell<vec3i(32)) && input.light.x>0. {
        let point = textureLoad(lamp_field,vec2i(cell.x,cell.y+32*cell.z),0);
        let blend = (1.-smoothstep(12.,16.,length(p))) * smoothstep(.002,.055,point.w);
        let lit = point.rgb / max(.001,point.w);
        torch = mix(torch,vec3f(local_light(input.light.x).r)*(.13+.87*lit),blend);
    }
    if HAND_LIGHT {
        let held = f32(max(frame.held_light.x,frame.held_light.y))/15.;
        let strength = saturate(held-length(p+vec3f(0.,.48,0.))*.095);
        let squared = strength*strength;
        let tint = mix(vec3f(1.,.44,.144),vec3f(1.,.59,.277),input.light.x);
        torch = max(torch,tint*(squared*(.25+1.26*squared)));
    }
    if plant { return foliage(input,shade,max(torch,input.colored_light),blade_span); }

    let map = block_normal_map(input.uv);
    let spec = block_specular_map(input.uv);
    let t = input.tangent.xyz;
    let b = cross(input.normal,t)*input.tangent.w;
    let xy = map.rg*2.-1.;
    let z = sqrt(max(.02,1.-dot(xy,xy)));
    var n = base;
    if USE_NORMALS && block_pbr_maps() { n = normalize(n*z+t*xy.x+b*xy.y); }
    var ao = input.ao*mix(1.,map.b,.62);
    var color = input.albedo.rgb*input.tint.rgb;
    var gloss = spec.r;
    if soil || rock {
        // Like surface.fsh, mix the strata in texture space before lighting.
        let id=select(select(2u,1u,mat==10u),mat,mat>=29u);
        let unlit=pow(max(input.albedo.rgb,vec3f(0.)),vec3f(1./2.2));
        var layer=Rock(unlit,n,ao,gloss);
        if soil && substrate>.88 && (bed<.999 || length(p)>38.) {
            layer=erosion(input,base,input.normal,deposits,id,layer);
        }
        if rock || substrate<.999 {
            let stone=outcrop(input,pixel);
            let weight=select(1.-smoothstep(.88,1.,substrate),1.,rock);
            layer.color=mix(layer.color,stone.color,weight);
            layer.normal=normalize(mix(layer.normal,stone.normal,weight));
            layer.gloss=mix(layer.gloss,stone.gloss,weight);
            layer.ao=mix(layer.ao,stone.ao*input.ao,weight);
        }
        if cliff>=.002 && deposits.y==0. {
            layer=scarp(input,base,input.normal,cliff,substrate,layer);
        }
        if bed>.001 { layer=riverbed(input,base,input.normal,bed,substrate,layer); }
        if soil && bed<.999 {
            let world=p+frame.camera_position;
            let variation=(cloud_field((world.xz+.53*world.y)/94.).b-.5)*smoothstep(.88,1.,substrate);
            layer.color*=1.+variation*.34;
            if id==1u { layer.color*=1.+vec3f(.13,.012,-.13)*variation; }
        }
        color=pow(max(layer.color,vec3f(0.)),vec3f(2.2));
        n=layer.normal;
        ao=layer.ao;
        gloss=layer.gloss;
    }
    let porosity = select(spec.b*255./64.,.35,spec.b>.25);
    let film = wet_film(input,color,gloss,n);
    color = film.albedo;
    gloss = film.gloss;
    n = film.normal;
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
    let dry_f0 = select(vec3f(max(.025,spec.g)),color,metal);
    let f0 = mix(mix(dry_f0,vec3f(.02037),film.coverage),vec3f(.0056),bed);
    let fres = f0+(1.-f0)*pow(1.-saturate(dot(v,h)),5.);
    let diffuse = select(color,vec3f(0.),metal);
    let solar = direct_light()*shade*(diffuse*max(0.,nl) + fres*ggx*mask);
    let sky = input.light.y;
    let open = sky*sky;
    let day = smoothstep(-.09,.12,frame.sun_direction.y);
    let forest = select(0.,day*smoothstep(.06,.48,sky),input.material==13u);
    let access = mix(open*(.60+.40*open),sky*(.77+.23*sky),forest);
    let sky_irradiance = directional_ambient(n,forest,access);
    let ambient = diffuse*(sky_irradiance+max(torch,input.colored_light)+vec3f(.012))*ao;
    let glow = select(spec.a,0.,spec.a>=.999);
    let source = select(0.,input.emission,input.light_source_whole || max(color.r,max(color.b,color.g))>=input.light_source_threshold);
    let radiance = color*max(glow,source)*3.2*LANTERN_GLARE;
    let sheen = sky_light()*input.light.y*gloss*gloss*(f0+(1.-f0)*pow(1.-nv,5.));
    var alpha = input.albedo.a;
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
    set_surface(n,gloss,0.);
    let reflectance = mix(select(mix(spec.g,.02037,film.coverage),spec.g,metal),.0056,bed);
    set_surface_material(reflectance,porosity,max(source,glow),input.material);
    set_surface_albedo(diffuse,input.light.xy,ao);
    return Surface(vec4f(lit,alpha));
}
