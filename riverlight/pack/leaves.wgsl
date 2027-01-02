// Riverlight 1.0, Angais. Two-sided leaf and blade transport from lib/leaves.glsl.
// Light is irradiance divided by pi. All colours in the BSDF are scene linear.

fn leaf_pow5(x: f32) -> f32 {
    let y = x*x;
    return x*y*y;
}

fn leaf_unit(v: vec3f) -> vec3f {
    return v*inverseSqrt(max(dot(v,v),1.e-10));
}

// Mean visible front and back area of a cluster of unresolved leaves.
fn leaf_cluster(lv: f32) -> vec2f {
    let q = lv*lv;
    let total = .42441318+q*(.21514068+.02711280*q*q);
    return max(vec2f(0.),.5*total+vec2f(lv,-lv)*(1./3.));
}

fn leaf_fresnel(c: f32, q: f32) -> f32 {
    let t = sqrt(max(0.,1.-q*(1.-c*c)));
    let m = sqrt(q);
    let s = (m*c-t)/(m*c+t);
    let p = (c-m*t)/(c+m*t);
    return .5*(s*s+p*p);
}

// The projected vertical estimates the vein axis on a blade. Keep the
// product of the two GGX slope parameters fixed while stretching the lobe.
fn leaf_wax(n: vec3f, v: vec3f, l: vec3f, nv: f32, nl: f32,
            alpha2: f32, eta2: f32, blade: bool) -> f32 {
    if nl<=0. || nv<.0001 { return 0.; }
    let h = leaf_unit(v+l);
    let nh = saturate(dot(n,h));
    let h2 = max(0.,1.-nh*nh);
    let v2 = max(0.,1.-nv*nv);
    let l2 = max(0.,1.-nl*nl);
    var hv = h2;
    var spread = vec2f(v2,l2);
    if blade {
        let length2 = max(.0001,1.-n.y*n.y);
        let stretch = 1.+1.24*length2;
        let axis_h = h.y-n.y*nh;
        let axis_vl = vec2f(v.y,l.y)-n.y*vec2f(nv,nl);
        let ht2 = min(h2,axis_h*axis_h/length2);
        let uv2 = min(spread,axis_vl*axis_vl/length2);
        hv = ht2*stretch+(h2-ht2)/stretch;
        spread = uv2/stretch+(spread-uv2)*stretch;
    }
    let d = hv+nh*nh*alpha2;
    let distribution = alpha2/(d*d);
    let projected = sqrt(vec2f(nv*nv,nl*nl)+alpha2*spread);
    let masking = .5/max(.00001,dot(vec2f(nl,nv),projected));
    let fresnel = leaf_fresnel(saturate(dot(h,v)),eta2);
    return nl*min(3.5/max(nl,nv),fresnel*masking*distribution);
}

const LEAF_WATER_INDEX = 1.333;

fn blade_ray(to_source: vec3f) -> vec3f {
    let side = to_source.xz/LEAF_WATER_INDEX;
    return vec3f(side.x,sqrt(max(0.,1.-dot(side,side))),side.y);
}

// 'sheet' holds perceptual roughness, F0 and thinness. IDs follow the
// original deferred material byte (5 crown, 6/7 grass, 8 aquatic, 9 flower).
fn plant_light(id: u32, albedo: vec3f, normal: vec3f, view: vec3f, light: vec3f,
               sheet: vec3f, distance_m: f32, irradiance: vec3f, indirect: vec3f,
               sky: vec3f, openness: f32, ao: f32) -> vec3f {
    let leaf = id==5u;
    let blade = id>=6u && id<=8u;
    var wet = select(0.,frame.wetness*smoothstep(.41,.95,openness),frame.dimension==0);
    var f0 = mix(clamp(sheet.y,.017,.075),.0204,wet*.85);
    var r = sqrt(f0);
    let ratio = (1.-r)/(1.+r);
    var eta2 = ratio*ratio;
    var l = light;
    var v = view;
    var sun = irradiance;
    if id==8u {
        // Preserve horizontal flux as the beam enters the water.
        wet = 0.;
        r = sqrt(clamp(sheet.y,.024,.075));
        let relative = LEAF_WATER_INDEX*(1.-r)/(1.+r);
        eta2 = relative*relative;
        let contrast = (1.-relative)/(1.+relative);
        f0 = contrast*contrast;
        let up = max(0.,l.y);
        l = blade_ray(l);
        sun *= up/l.y;
        if frame.eye_in==0u && v.y>0. { v = blade_ray(v); }
    }
    let thin = saturate(sheet.z);
    let n = select(normal,-normal,dot(normal,v)<0.);
    let nv = saturate(dot(n,v));
    let nl = clamp(dot(n,l),-1.,1.);
    let lv = clamp(dot(l,v),-1.,1.);
    let pixel = distance_m*2./max(1.,frame.resolution.y*abs(frame.projection[1].y));
    let blur = smoothstep(.003,select(.022,.043,leaf),pixel);
    let area = select(smoothstep(0.,.19+.13*blur,nv),smoothstep(.015,.39+.08*blur,nv),leaf);
    let unresolved = 1.-area*mix(select(.76,.88,leaf),select(.35,.48,leaf),blur);
    let alpha = clamp(sheet.x*sheet.x*select(.59,.63,leaf),.139,.66);
    let width = alpha*(1.-.31*wet);
    let alpha2 = width*width+.061*blur;

    // Beer-Lambert transmission shares the reflection budget per channel.
    let mu = vec2f(nv,abs(nl));
    let slant = inverseSqrt(1.-eta2*(1.-mu*mu));
    let path = 1.+.34*(1.-unresolved)*(.5*(slant.x+slant.y)-1.);
    var rho = clamp(albedo,vec3f(0.),vec3f(.97));
    let travel = (1.+.29*(1.-thin))*path;
    var tau = pow(rho,vec3f(travel))*(1.37*thin*THIN_LEAF_LIGHT);
    let scale = .94/max(vec3f(.94),rho+tau);
    rho *= scale;
    tau *= scale;

    let enter = (1.-f0)*(1.-leaf_pow5(1.-mu.y));
    let leave = (1.-f0)*(1.-leaf_pow5(1.-mu.x));
    let mean = (1.-f0)*(20./21.);
    let projected = max(vec2f(nl,-nl),vec2f(0.));
    let cosines = mix(projected*(enter*leave),leaf_cluster(lv)*(mean*mean),unresolved);
    let body = rho*cosines.x+tau*cosines.y;
    let sheen = leaf_wax(n,v,l,nv,nl,alpha2,eta2,blade)*(1.-unresolved);
    let direct = (body*(1.-.11*wet)+sheen)*sun*mix(.74,1.,ao);

    // Crown openness already accounts for the needles above this spray.
    let incident_sky = sky*(select(openness*openness,openness,leaf)*ao);
    let tilt = n.y*area*select(1.,1.-.56*blur,leaf);
    let reverse_sky = select(.16-.115*tilt,.26-.21*tilt,leaf);
    var fill = indirect*rho+incident_sky*tau*reverse_sky;
    var outgoing = .47+.44*blur;
    if leaf { outgoing = max(outgoing,1.-area); }
    fill *= mean*mix(leave,mean,outgoing)*(1.-.11*wet);
    let sky_cosine = max(0.,2.*nv*n.y-v.y);
    let wax_sky = f0+(1.-f0)*leaf_pow5(1.-nv)*(.21/(1.+9.*alpha2));
    var sky_return = wax_sky*(.12+.69*sky_cosine);
    if leaf {
        let avg_wax = f0+(1.-f0)*(.01/(1.+9.*alpha2));
        sky_return = mix(avg_wax*(.12+.69*.25),sky_return,area);
    }
    return direct+fill+incident_sky*sky_return;
}

// Riverlight's procedural blades already carry linear colour and occlusion.
// The native UV maps side into [0,1] and reverses the height coordinate.
fn meadow_albedo(input: MaterialInput, span: f32) -> vec3f {
    let side = abs(2.*input.uv.x-1.);
    let height = 1.-input.uv.y;
    let ridge = 1.-smoothstep(.04,.18,side);
    var color = input.tint.rgb*(1.+.135*ridge-.07*side);
    if height>2.65 {
        let kernel = cos((height-2.67)*201.+side*3.2);
        color *= 1.17+.16*kernel*(1.-smoothstep(.007,.017,span));
    }
    return color;
}

// Match surface.fsh's tint and weather variation in texture space, then
// return to scene linear for the lighting pass. The engine owns coverage.
fn foliage(input: MaterialInput, shade: f32, torch: vec3f, blade_span: f32) -> Surface {
    let leaf = input.material==1u;
    let procedural = input.material==3u;
    let id = select(select(input.material,6u,input.material==2u || procedural),5u,leaf);
    let p = input.position;
    let distance_m = length(p);
    let v = leaf_unit(-p);
    let face = leaf_unit(input.normal);
    var n = face;
    var color = vec3f(0.);
    var opacity = input.albedo.a;
    var vertex_ao = input.ao;
    var f0 = .04;
    var thin = select(.65,.84,leaf);
    var gloss = select(.27,.41,leaf);
    var emission = 0.;
    if procedural {
        if dot(n,v)<0. { n = -n; }
        color = meadow_albedo(input,blade_span);
        opacity = 1.;
        gloss = 1.-input.displaced;
        f0 = .035;
        thin = .83;
    } else {
        let angle = abs(dot(face,v));
        let detail = select(.70,mix(.3944,.58,smoothstep(.14,.43,angle)),leaf);
        let base_lod = block_texture_lod();
        let lod = max(0.,base_lod+log2(detail));
        var texel = input.albedo;
        if base_lod>0. { texel = block_texture_level(input.uv,lod); }
        // Vertex AO is decoded by Horizon. Iris read this factor directly.
        vertex_ao = clamp(pow(input.ao,1./2.2),.08,1.);
        if USE_NORMALS && block_pbr_maps() {
            let nr = block_normal_map_level(input.uv,lod);
            let sp = block_specular_map_level(input.uv,lod);
            let xy = nr.rg*2.-1.;
            let len = dot(xy,xy);
            if len>.00005 && len<1.17 {
                let t = leaf_unit(input.tangent.xyz-face*dot(face,input.tangent.xyz));
                let b = leaf_unit(cross(face,t))*input.tangent.w;
                let micro = face*sqrt(max(.005,1.-len))+t*xy.x-b*xy.y;
                n = leaf_unit(mix(face,micro,1.-.8*smoothstep(28.,94.,distance_m)));
            }
            vertex_ao *= mix(.42,1.,nr.b);
            if sp.r>.001 || sp.g>.001 {
                gloss = sp.r;
                if sp.g>.002 { f0 = sp.g; }
                if sp.b>.259 {
                    let mapped = (sp.b-.255)/.745;
                    thin = select(max(thin,mapped),mapped,leaf);
                }
                if sp.a<.998 { emission = sp.a; }
            }
        }
        let tint = pow(input.tint.rgb,vec3f(1./2.2));
        let paint = pow(texel.rgb,vec3f(1./2.2));
        var rgb = paint*tint;
        let world = p+frame.camera_position;
        if leaf && tint.r>.998 && abs(tint.g-.968627)<.002 && abs(tint.b-.996078)<.002 {
            let uv = world.xz+world.y*vec2f(.35,-.64);
            let lobes = cloud_field(uv/27.).a;
            let grains = cloud_field(uv/4.).b;
            let cover = smoothstep(.35,.68,.24*abs(n.y)+.65*lobes+.31*grains);
            let snow = vec3f(.895,.925,.945)*(.81+.22*grains+.16*abs(n.y));
            rgb = mix(paint,snow,cover);
            gloss = mix(gloss,.32,cover);
            thin *= 1.-.76*cover;
            f0 = mix(f0,.025,cover);
        }
        if id==6u {
            let dryness = cloud_field((world.xz+world.y*.073)/71.).a;
            rgb *= mix(vec3f(.78,.88,.81),vec3f(1.09,1.04,.87),smoothstep(.36,.71,dryness));
        }
        let variation = cloud_field((world.xz+.53*world.y)/94.).b-.5;
        rgb *= 1.+variation*.34;
        rgb *= 1.+vec3f(.13,.012,-.13)*variation;
        if tint.g-tint.b>.16 {
            rgb = mix(rgb,vec3f(dot(rgb,vec3f(.2126,.7152,.0722))),.13);
        }
        color = pow(max(rgb,vec3f(0.)),vec3f(2.2));
    }

    // Contact occlusion and nearby bounces arrive in the media pass.
    let sky = sky_light();
    let day = smoothstep(-.09,.12,frame.sun_direction.y);
    let light = input.light.y;
    let forest = select(0.,day*smoothstep(.06,.48,light),leaf);
    let ao = mix(.07,1.,pow(vertex_ao,mix(1.35,.76,forest)));
    var openness = light*light;
    var ambient = sky*(.48+.52*(.52+.48*n.y));
    var local = torch;
    if frame.dimension==0 {
        let access = mix(openness*(.60+.40*openness),light*(.77+.23*light),forest);
        ambient = directional_ambient(n,forest,access);
        if leaf { openness = access; }
        let enclosed = 1.-smoothstep(.20,.90,light);
        let lit_room = enclosed*smoothstep(.22,.74,input.light.x);
        let balance = mix(vec3f(1.),vec3f(.85,1.02,1.37),lit_room);
        local *= balance*(1.+enclosed*mix(.48,1.04,day));
        ambient *= 1.+.83*enclosed;
    }
    ambient += vec3f(.004,.00465,.0065)*(.60+1.4*frame.brightness)
             + frame.night_vision*vec3f(.47,.52,.49);
    let indirect = (ambient+local)*ao;
    let sheet = vec3f(1.-gloss,f0,thin);
    let lit = plant_light(id,color,n,v,frame.light_direction,sheet,distance_m,
                          direct_light()*shade,indirect,sky,openness,ao);
    set_surface(n,gloss,1.);
    set_surface_material(f0,thin,emission,input.material);
    set_surface_albedo(color,input.light,ao);
    return Surface(vec4f(lit+color*(emission*3.85),opacity));
}
