// Riverlight optics. Distances are metres. Air and water IOR 1.000 / 1.333.
override RIPPLE_STRENGTH: f32 = 1.;
override MS_WATER_QUALITY: i32 = 1;
override SUN_RADIUS: f32 = 1.;

fn fresnel(mu: f32, eta: f32) -> f32 {
    let cos2 = 1.-eta*eta*(1.-mu*mu);
    if cos2 <= 0. { return 1.; }
    let mt = sqrt(cos2);
    let s = (eta*mu-mt)/max(.000001,eta*mu+mt);
    let p = (mu-eta*mt)/max(.000001,mu+eta*mt);
    return .5*(s*s+p*p);
}

fn packet(p: vec2f, tile: vec2f, span: f32, speed: vec2f, fall: f32) -> vec2f {
    let rate = speed-vec2f(0.,round(fall/span));
    let whole = (floor(frame.time)*(rate%3600.))%3600.;
    let drift = fract((whole+fract(frame.time)*rate)/3600.);
    let sub = fract(p/span-drift)*128.+.5;
    return textureSampleLevel(wave_phase,rl_spectrum_sampler,(tile*129.+sub)/258.,0.).xy;
}

fn spectrum(p: vec2f, pixel: f32, side: f32) -> vec3f {
    let axis = normalize(mix(vec2f(.72134607,.69257480),vec2f(1.,0.),side));
    let basis = mat2x2f(axis,vec2f(-axis.y,axis.x));
    let q = basis*p;
    let sigma = mix(.50,.59,smoothstep(.018,.060,pixel));
    let radius = pixel*mix(sigma/.39,1.,side);
    let z = min(radius*radius,25.);
    let a = vec4f(3.02165,27.45706,265.13688,3156.24459);
    let b = vec4f(5.94705,282.4847,5440.61466,1188853.79);
    var w = 1./(1.+z*(a+z*b));
    if MS_WATER_QUALITY == 0 { w.w = 0.; }
    w *= smoothstep(vec4f(.004),vec4f(.03),w);
    let rms = vec4f(.0065,.0165,.0245,.0155);
    let amplitude = RIPPLE_STRENGTH+.55*side+frame.rain*.30;
    let variance = (.000036+.5*dot(rms*rms,1.-w*w))*amplitude*amplitude;
    let fall = 3.315*3600.*side;
    var v = w.x*packet(q,vec2f(0.),20.48,vec2f(2.,8.),fall);
    if w.y>0. { v += w.y*packet(q,vec2f(1.,0.),6.4,vec2f(7.,24.),fall); }
    if w.z>0. { v += w.z*packet(q,vec2f(0.,1.),1.84,vec2f(23.,84.),fall); }
    if w.w>0. { v += w.w*packet(q,vec2f(1.),.364,vec2f(119.,425.),fall); }
    return vec3f((v*basis)*amplitude,variance);
}

fn opaque_point(uv: vec2f) -> vec3f {
    let pixel = vec2i(clamp(uv*frame.resolution, vec2f(0.),frame.resolution-1.));
    let depth = textureLoad(opaque_depth, pixel, 0);
    let clip = vec4f(uv*vec2f(2.,-2.)+vec2f(-1.,1.)-frame.jitter,max(depth,1.e-7),1.);
    let view = frame.projection_inverse * clip;
    return (frame.view_inverse * vec4f(view.xyz/max(view.w,1.e-7),0.)).xyz;
}

fn project(p: vec3f) -> vec3f {
    let clip = frame.projection * (frame.view * vec4f(p,1.));
    return vec3f((clip.xy/max(clip.w,1.e-5) + frame.jitter)*vec2f(.5,-.5)+.5,clip.w);
}

fn inside(q: vec3f) -> bool {
    return q.z>0. && all(q.xy>vec2f(.001)) && all(q.xy<vec2f(.999));
}

// Bracket the intersection against the immutable opaque copy. A foreground
// silhouette must never leak into the transmitted ray.
fn trace_water(origin: vec3f, ray: vec3f, max_path: f32, count: i32) -> vec3f {
    var lo = .025;
    for(var i=1; i<=count; i++) {
        let u = f32(i)/f32(count);
        var hi = .025+max_path*u*u;
        let sample_pos = origin+ray*hi;
        let q = project(sample_pos);
        if !inside(q) { break; }
        let scene = opaque_point(q.xy);
        let separation = length(sample_pos)-length(scene);
        if separation >= 0. {
            if separation > (hi-lo)*1.65+.16 { break; }
            for(var j=0; j<4; j++) {
                let t = (lo+hi)*.5;
                let p = origin+ray*t;
                if length(p) >= length(opaque_point(project(p).xy)) { hi=t; }
                else { lo=t; }
            }
            let hit = project(origin+ray*hi);
            return vec3f(hit.xy,hi);
        }
        lo=hi;
    }
    return vec3f(0.);
}

fn rain_slope(coord: vec2f, pixel: f32) -> vec2f {
    if frame.rain <= 0. || pixel > .13 { return vec2f(0.); }
    let p = coord*2.1;
    let noise = cloud_field((floor(p)+.5)/512.);
    let age = fract(frame.time*1.68+noise.x);
    let q = fract(p)-mix(vec2f(.22),vec2f(.78),noise.yz);
    let r = length(q);
    let phase = r-age*.42;
    let strength = exp(-phase*phase*340.) * sin(phase*80.) * (1.-age);
    return q/max(r,.0001)*strength*.056*frame.rain*(1.-smoothstep(.04,.13,pixel))
        * (1.-smoothstep(.18,.23,r));
}

fn water(input: MaterialInput, pixel: f32, sun: f32) -> Surface {
    let world = input.position+frame.camera_position;
    let side = 1.-smoothstep(.02,.72,abs(input.normal.y));
    let across = select(vec3f(1.,0.,0.),vec3f(0.,0.,1.),abs(input.normal.x)>.65);
    let vertical = vec3f(dot(world,across),world.y,0.);
    let coord = mix(world.xz,vertical.xy,side);
    let band = spectrum(coord,pixel,side);
    var s = band.xy + rain_slope(world.xz,pixel)*(1.-side);
    var foam = 0.;
    if side > .01 {
        let sheet = textureSampleLevel(rl_waves,rl_waves_sampler,coord*vec2f(.86,.16)+vec2f(0.,frame.time*(1910./3600.)),0.);
        let fine = coord*vec2f(1.76,.29)+vec2f(0.,frame.time*(3195./3600.));
        let froth = textureSampleLevel(rl_waves,rl_waves_sampler,fine+.05*(sheet.rg-.5),0.);
        s.x += (sheet.r-.5)*1.24*side/(1.+8.*pixel);
        s.y *= 1.-.59*side;
        foam = smoothstep(.5,.82,froth.b*.6+sheet.b*.4)*side;
    }
    let v = normalize(-input.position);
    let perturb = mix(vec3f(s.x,0.,s.y),across*s.x+vec3f(0.,s.y,0.),side);
    let under = frame.eye_in == 1u;
    let n = normalize(input.normal-select(perturb,-perturb,under));
    let mu = saturate(dot(n,v));
    let eta = select(1./1.333,1.333,under);
    let f = fresnel(mu,eta);
    let reflected = reflect(-v,n);
    let bent = refract(-v,n,eta);
    let path = clamp(length(opaque_point(input.screen)-input.position),.001,48.);
    let steps = 6 + 5*MS_WATER_QUALITY;
    var refraction = vec3f(input.screen,path);
    if f<1. {
        let hit = trace_water(input.position,bent,min(36.,path*2.5+.4),steps);
        if hit.z>0. && length(opaque_point(hit.xy))>length(input.position) { refraction = hit; }
    }
    let picture = textureSampleLevel(opaque_color,reflection_sampler,refraction.xy,0.).rgb;
    let tint = pow(max(vec3f(0.),input.tint.rgb),vec3f(1./2.2));
    let tropic = smoothstep(.50,.82,tint.g)*smoothstep(.50,.80,tint.b);
    let peat = (1.-smoothstep(-.05,.11,tint.b-tint.g))*(1.-smoothstep(.52,.74,tint.b));
    let cold = (1.-smoothstep(.33,.455,tint.g))*smoothstep(.59,.77,tint.b);
    var absorb = mix(vec3f(.227,.069,.054),vec3f(.223,.048,.025),tropic);
    absorb = mix(mix(absorb,vec3f(.225,.055,.037),cold),vec3f(.276,.326,.619),peat);
    var scatter = mix(vec3f(.051,.065,.075),vec3f(.031,.042,.052),tropic);
    scatter = mix(mix(scatter,vec3f(.041,.052,.062),cold),vec3f(.166,.166,.155),peat);
    let extinction = absorb+scatter;
    let light = frame.light_direction;
    let down = saturate(light.y);
    let x = max(.001,1.+.79*.79-1.58*dot(bent,light));
    let phase = (1.-.79*.79)/(12.56637*x*sqrt(x));
    let lighting = sky_light()*input.light.y*input.light.y + local_light(input.light.x);
    let source = lighting*.32 + direct_light()*(phase*sun*down*3.14159265);
    let trans = exp(-extinction*select(refraction.z,0.,under));
    let bed = opaque_point(refraction.xy) + frame.camera_position;
    let d = max(0.,world.y-bed.y);
    let caustic_uv = bed.xz-light.xz*d*.75;
    let focus = packet(caustic_uv,vec2f(1.,0.),6.4,vec2f(7.,24.),0.);
    let spread = packet(caustic_uv+focus*d,vec2f(0.,1.),1.84,vec2f(23.,84.),0.);
    let caustic = clamp(1.+dot(focus,spread)*650.*d,.25,2.8);
    let transmitted = picture*trans*mix(1.,caustic,sun*exp(-.55*d)*down)
        + (1.-trans)*source*scatter/extinction;
    var reflected_color = atmosphere(reflected) * (input.light.y*input.light.y);
    if frame.has_reflection==1u && abs(world.y-frame.water_plane)<.75 && !under {
        let mirror_uv = input.screen+(frame.view*vec4f(perturb,0.)).xy*vec2f(.48,-.48);
        let mirror = textureSampleLevel(reflection,reflection_sampler,mirror_uv,0.);
        reflected_color = mix(reflected_color,mirror.rgb,mirror.a);
    }
    if MS_WATER_QUALITY>0 || under {
        let hit = trace_water(input.position,reflected,48.,steps+3);
        if hit.z>0. {
            let edge = min(hit.xy,1.-hit.xy);
            let weight = smoothstep(0.,.055,min(edge.x,edge.y));
            reflected_color = mix(reflected_color,textureSampleLevel(opaque_color,reflection_sampler,hit.xy,0.).rgb,weight);
        }
    }
    let half_dir = normalize(v+light+vec3f(.000001));
    let nh = max(.001,dot(n,half_dir));
    let variance = max(.000001,2.*band.z + pow(.0046505*SUN_RADIUS,2.)/8.);
    let lobe = exp((nh*nh-1.)/(variance*nh*nh))/(variance*nh*nh*nh*nh);
    let glint = min(4096.,lobe*fresnel(saturate(dot(v,half_dir)),1./1.333)/(4.*max(.03,mu)));
    let result = mix(transmitted,reflected_color,f) + direct_light()*sun*glint*smoothstep(0.,.045,dot(n,light));
    return Surface(vec4f(mix(result,lighting,foam),1.));
}
