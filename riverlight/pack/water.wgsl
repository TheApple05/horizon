// Riverlight optics. Distances are metres. Air and water IOR 1.000 / 1.333.
override RIPPLE_STRENGTH: f32 = 1.;
override MS_WATER_QUALITY: i32 = 1;
override SUN_RADIUS: f32 = 1.;

fn packet(p: vec2f, tile: vec2f, span: f32, speed: vec2f, fall: f32) -> vec2f {
    let rate = speed-vec2f(0.,round(fall/span));
    let whole = (floor(frame.time)*(rate%3600.))%3600.;
    let drift = fract((whole+fract(frame.time)*rate)/3600.);
    let sub = fract(p/span-drift)*128.+.5;
    return textureSampleLevel(wave_phase,rl_spectrum_sampler,(tile*129.+sub)/258.,0.).xy;
}

fn spectrum(p: vec2f, pixel: f32, side: f32, storm: f32) -> vec3f {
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
    let amplitude = RIPPLE_STRENGTH+.55*side+storm;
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
            for(var j=0; j<3+2*MS_WATER_QUALITY; j++) {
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

// Two dispersive capillary-gravity packets per rain cell. Event phases
// advance by an integer number of cycles across the one-hour wrap.
fn rain_drop(p: vec2f, cells: f32, rate: f32, k: f32, storm: f32, pixel: f32) -> vec3f {
    let grid = p*cells;
    let random = cloud_field((floor(grid)+.5)/512.).rgb;
    let freq = rate*(.8+.05*floor(8.99*random.y));
    let cycle = (frame.time%3600.)*freq+random.x;
    let epoch = floor(cycle)%18.;
    let seed = fract(random+random.x*vec3f(7.71,29.27,4.13)+epoch*vec3f(.618,.414,.271));
    let age = fract(cycle);
    let t = age/freq;
    let offset = (fract(grid)-.5+(seed.yz-.5)*.36)/cells;
    let r = max(.0001,length(offset));
    let tension = .0000728*k*k;
    let omega = sqrt((9.81+tension)*k);
    let speed = (9.81+3.*tension)/(2.*omega);
    let ring = r-speed*t;
    let sigma = .009+.018*t;
    let envelope = exp(-.5*ring*ring/(sigma*sigma)-.000002*k*k*t)
        *smoothstep(0.,.065,age)*(1.-smoothstep(.56,1.,age))*smoothstep(0.,.18,storm-seed.x*.82);
    let amplitude = (.00068+.00042*seed.z)*envelope*inverseSqrt(1.+r/.011)*exp(-.04167*k*k*pixel*pixel);
    let phase = k*r-omega*t;
    let slope = amplitude*(-k*sin(phase)-cos(phase)*ring/(sigma*sigma));
    return vec3f(offset*(slope/r),slope*slope);
}

fn water(input: MaterialInput, sun: f32) -> Surface {
    let world = input.position+frame.camera_position;
    let g = input.normal;
    let side = 1.-smoothstep(.25,.85,abs(g.y));
    let tangent = normalize(select(vec3f(g.z,0.,-g.x),vec3f(g.y,-g.x,0.),abs(g.y)>.75));
    let bitangent = cross(tangent,g)*select(-1.,sign(g.y),abs(g.y)>.75);
    let coord = mix(world.xz,vec2f(dot(world,tangent),world.y),side);
    let v = normalize(-input.position);
    let facing = abs(dot(v,g));
    let pixel = 2.*length(input.position)/(frame.resolution.y*abs(frame.projection[1].y)*max(facing,.032));
    let storm = frame.rain*smoothstep(.86,.99,input.light.y);
    let band = spectrum(coord,pixel,side,storm);
    var s = band.xy;
    var variance = band.z;
    var spray = 0.;
    if frame.precipitation==1u && storm>.02 && pixel<.05 && side<.2 {
        let turn = mat2x2f(.28,.96,-.96,.28);
        let p = coord+s*.021;
        let a = rain_drop(p,2.15,2.3,226.,storm,pixel);
        let b = rain_drop(turn*p+.75,2.8,2.9,306.,storm,pixel);
        s += a.xy+b.xy*turn;
        spray = saturate(8.*(a.z+b.z));
        variance += spray*.00035;
    }
    var bubbles = 0.;
    if side > .01 {
        let sheet = textureSampleLevel(rl_waves,rl_waves_sampler,coord*vec2f(.86,.16)+vec2f(0.,frame.time*(1910./3600.)),0.);
        let fine = coord*vec2f(1.76,.29)+vec2f(0.,frame.time*(3195./3600.));
        let froth = textureSampleLevel(rl_waves,rl_waves_sampler,fine+.05*(sheet.rg-.5),0.);
        let flow = side/(1.+8.*pixel);
        s.x += (sheet.r-.5)*1.24*flow;
        s.y *= 1.-.59*side;
        bubbles = smoothstep(.34,.76,sheet.b*.68+froth.b*.32)*(.50+sheet.a)*flow;
        variance += side*.0015;
    }
    let perturb = tangent*s.x+bitangent*s.y;
    let n = normalize(g-perturb*min(1.,.74*facing/max(.0001,dot(v,perturb))));
    let mu = saturate(dot(n,v));
    let under = frame.eye_in==1u;
    let eta = select(AIR_WATER,IOR,under);
    let f = fresnel(mu,eta);
    let reflected = reflect(-v,n);
    let bent = refract(-v,n,eta);
    let tint = pow(max(vec3f(0.),input.tint.rgb),vec3f(1./2.2));
    let m = water_medium(tint,input.light.y,input.light.x,sun);
    let steps = vec3i(8,26,42)[MS_WATER_QUALITY];
    set_surface(n,1.,.5);

    if under {
        let hit = trace_water(input.position,reflected,80.,steps);
        var scene = vec3f(0.);
        var distance_m = 80.;
        if hit.z>0. {
            scene = textureSampleLevel(opaque_color,reflection_sampler,hit.xy,0.).rgb;
            distance_m = hit.z;
        }
        let inside_color = water_path(scene,m,distance_m,0.,max(0.,-reflected.y*distance_m),reflected);
        if f>=1. { return Surface(vec4f(inside_color,1.)); }
        let through = trace_water(input.position,bent,64.,steps);
        var air = atmosphere(bent)*input.light.y*input.light.y;
        if through.z>0. { air = textureSampleLevel(opaque_color,reflection_sampler,through.xy,0.).rgb; }
        return Surface(vec4f(mix(air*IOR*IOR,inside_color,f),1.));
    }

    let front = opaque_point(input.screen);
    let path = clamp(length(front-input.position),.001,48.);
    let hit_bed = trace_water(input.position,bent,min(36.,path*2.5+.4),steps);
    let accepted = hit_bed.z>0. && length(opaque_point(hit_bed.xy))>length(input.position);
    let refraction = select(vec3f(input.screen,path),hit_bed,accepted);
    let picture = textureSampleLevel(opaque_color,reflection_sampler,refraction.xy,0.).rgb;
    let bed = opaque_point(refraction.xy)+frame.camera_position;
    let d = clamp(world.y-bed.y,0.,refraction.z);
    let light = refracted_light();
    let caustic_uv = bed.xz-light.xz*(d/light.y);
    let focus = packet(caustic_uv,vec2f(1.,0.),6.4,vec2f(7.,24.),0.);
    let spread = packet(caustic_uv+focus*d,vec2f(0.,1.),1.84,vec2f(23.,84.),0.);
    let caustic = clamp(1.+dot(focus,spread)*650.*d,.25,2.8);
    let ballistic = m.beam_fraction*exp(-PHASE_G*m.scatter*(d/light.y));
    let transmitted = water_path(picture*mix(vec3f(1.),vec3f(caustic),ballistic),m,refraction.z,0.,d,bent)*AIR_WATER*AIR_WATER;
    var reflected_color = atmosphere(reflected) * (input.light.y*input.light.y);
    if frame.has_reflection==1u && abs(world.y-frame.water_plane)<.75 {
        let mirror_uv = input.screen+(frame.view*vec4f(perturb,0.)).xy*vec2f(.48,-.48);
        let mirror = textureSampleLevel(reflection,reflection_sampler,mirror_uv,0.);
        reflected_color = mix(reflected_color,mirror.rgb,mirror.a);
    }
    let hit = trace_water(input.position,reflected,48.,steps);
    if hit.z>0. {
        let edge = min(hit.xy,1.-hit.xy);
        let weight = smoothstep(0.,.055,min(edge.x,edge.y));
        reflected_color = mix(reflected_color,textureSampleLevel(opaque_color,reflection_sampler,hit.xy,0.).rgb,weight);
    }
    if hit.z==0. && MS_WATER_QUALITY>0 && g.y>.9 {
        let old = hidden_bank(input.position,reflected);
        reflected_color = mix(reflected_color,old.rgb,old.a);
    }
    let result = mix(transmitted,reflected_color,f)+glitter(v,n,variance,sun,.0046505*SUN_RADIUS);
    let foam = m.sky+direct_light()*(sun*max(dot(g,frame.light_direction),0.));
    let aeration = saturate(.19*spray+.17*bubbles);
    return Surface(vec4f(mix(result,foam*.72,aeration),1.));
}
