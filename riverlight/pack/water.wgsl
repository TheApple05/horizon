// Riverlight optics. Distances are metres. Air and water IOR 1.000 / 1.333.
override RIPPLE_STRENGTH: f32 = 1.;
override MS_WATER_QUALITY: i32 = 1;
const WAVE_FRAME = mat2x2f(.72134607,.69257480,-.69257480,.72134607);
const SOLAR_RADIUS = .0046505;

fn packet(p: vec2f, tile: vec2f, span: f32, speed: vec2f, fall: f32) -> vec2f {
    let rate = speed-vec2f(0.,round(fall/span));
    let whole = (floor(frame.time)*(rate%3600.))%3600.;
    let drift = fract((whole+fract(frame.time)*rate)/3600.);
    let sub = fract(p/span-drift)*128.+.5;
    return textureSampleLevel(wave_phase,rl_spectrum_sampler,(tile*129.+sub)/258.,0.).xy;
}

fn wave_weights(pixel: f32) -> vec4f {
    let z = min(pixel*pixel,25.);
    let a = vec4f(3.02165,27.45706,265.13688,3156.24459);
    let b = vec4f(5.94705,282.4847,5440.61466,1188853.79);
    var w = 1./(1.+z*(a+z*b));
    if MS_WATER_QUALITY == 0 { w.w = 0.; }
    return w*smoothstep(vec4f(.004),vec4f(.03),w);
}

fn spectrum(p: vec2f, pixel: f32, side: f32, storm: f32) -> vec3f {
    var basis = WAVE_FRAME;
    if side>0. {
        let axis = normalize(mix(WAVE_FRAME[0],vec2f(1.,0.),side));
        basis = mat2x2f(axis,vec2f(-axis.y,axis.x));
    }
    let q = basis*p;
    let sigma = mix(.50,.59,smoothstep(.018,.060,pixel));
    let w = wave_weights(pixel*mix(sigma/.39,1.,side));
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

// Riverlight 1.0 lib/focus.glsl. Measure the displacement per metre of depth
// from the flat-water ray, in the same wind basis as the cached Fourier slopes.
fn bend_ray(slope: vec2f, light: vec3f, q: vec2f) -> vec2f {
    let h = 1.-AIR_WATER*AIR_WATER;
    let m = AIR_WATER*(light.y-dot(slope,light.xz));
    let d = h/(sqrt(h*(1.+dot(slope,slope))+m*m)+m);
    return (d*slope-AIR_WATER*light.xz)/max(.10,d+AIR_WATER*light.y)+q;
}

// Mass and first moment of a beam clipped to a receiver. Fold the tails
// into the outer cells so that even a folded ray bundle conserves its flux.
fn clip_beam(a: f32, b: f32, variance: f32, j: i32, count: i32) -> vec2f {
    let delta = b-a;
    let inv = inverseSqrt(max(.0025,(5./3.)*delta*delta+20.*variance));
    var cuts = clamp((vec2f(-.5,.5)-.5*(a+b))*inv,vec2f(-.5),vec2f(.5));
    if j==1 { cuts.y = .5; }
    if j==count-1 { cuts.x = -.5; }
    let sum2 = dot(cuts,cuts);
    let density = max(0.,1.5-2.*(sum2+cuts.x*cuts.y));
    let weight = (cuts.y-cuts.x)*density;
    let mean = (cuts.x+cuts.y)*(.75-1.5*sum2)/max(.00001,density);
    return vec2f(weight,saturate(.5+mean*(delta*inv)));
}

// First transport each column along the wind. The second sweep carries the
// flux and the transverse centroid from the first sweep into the receiver.
fn gather_beam(origin: vec2f, spacing: vec2f, scale: vec2f, width2: vec2f,
               light: vec3f, q: vec2f, reach: vec2f, fine: f32, cap: f32) -> f32 {
    let cols = select(3,4,MS_WATER_QUALITY>=2);
    let rows = select(5,6,MS_WATER_QUALITY>=2);
    let end = .5*vec2f(f32(cols-1),f32(rows-1));
    let limit = end-.1;
    let amplitude = RIPPLE_STRENGTH+frame.rain;
    var flux = 0.;
    var prev_line = vec2f(0.);
    for(var i=0;i<4;i++) {
        if i>=cols { break; }
        let x = f32(i)-end.x;
        var line = vec2f(0.);
        var prev = vec2f(0.);
        for(var j=0;j<6;j++) {
            if j>=rows { break; }
            let z = f32(j)-end.y;
            let p = origin+spacing*vec2f(x,z);
            var slope = reach+amplitude*packet(p,vec2f(1.,0.),6.4,vec2f(7.,24.),0.);
            if fine>0. { slope += fine*amplitude*packet(p,vec2f(0.,1.),1.84,vec2f(23.,84.),0.); }
            if MS_WATER_QUALITY>=2 && cap>0. {
                slope += cap*amplitude*packet(p,vec2f(1.),.364,vec2f(119.,425.),0.);
            }
            var ray = scale*bend_ray(slope,light,q);
            ray.y = z+clamp(ray.y,-limit.y,limit.y);
            if j>0 {
                let hit = clip_beam(prev.y,ray.y,width2.y,j,rows);
                line += vec2f(1.,mix(prev.x,ray.x,hit.y))*hit.x;
            }
            prev = ray;
        }
        line.y = x+clamp(line.y/max(.00001,line.x),-limit.x,limit.x);
        if i>0 {
            let hit = clip_beam(prev_line.y,line.y,width2.x,i,cols);
            flux += mix(prev_line.x,line.x,hit.y)*hit.x;
        }
        prev_line = line;
    }
    return flux;
}

fn project_variance(cov: vec3f, q: vec2f, spread: f32) -> vec2f {
    let d = 1.+q*q;
    let xz = q.x*q.y;
    return spread*spread*(d*d*cov.xy+xz*xz*cov.yx+2.*xz*d*cov.z);
}

fn sun_variance(light: vec3f, t: f32, column: f32) -> vec2f {
    let eta2 = AIR_WATER*AIR_WATER;
    let t2 = t*t;
    let anisotropy = (2.*eta2-1.-eta2*eta2*dot(light.xz,light.xz))/(t2*t2);
    let footprint = .5*SOLAR_RADIUS*AIR_WATER*column/t;
    return footprint*footprint*(1.+anisotropy*light.xz*light.xz);
}

fn focus_beam(origin: vec2f, light: vec3f, q: vec2f, t: f32, column: f32, pixel: f32) -> f32 {
    // Covariance of the original spectrum, in wave coordinates (xx, zz, xz).
    let gravity = vec3f(72.699,199.551,-34.495)*1.e-6;
    let ripple = vec3f(259.551,340.699,131.794)*1.e-6;
    let capillary = vec3f(55.937,184.313,-14.221)*1.e-6;
    let tail = capillary+vec3f(.000036,.000036,0.);
    let spread = column*(1.-AIR_WATER*light.y/t)*(RIPPLE_STRENGTH+frame.rain);
    var variance = sun_variance(light,t,column)+pixel*pixel/12.+project_variance(tail,q,spread);
    let blur = sqrt(max(variance.x,variance.y));
    let deep = smoothstep(.009,.028,blur);
    let fine = (1.-smoothstep(.017,.048,pixel))*(1.-smoothstep(.023,.065,blur));
    let ripple_var = project_variance(ripple,q,spread);
    variance += (1.-fine*fine)*ripple_var;
    var motion = project_variance(gravity,q,spread)+fine*fine*ripple_var;
    var pitch = mix(.050,.014375,fine);
    var cap = 0.;
    if MS_WATER_QUALITY>=2 {
        let dt = min(4.,40.*frame.delta_time);
        let x = dt*dt;
        let shutter = 1./(1.+x*(.09181+x*(.28823+x*.02180)));
        cap = shutter*wave_weights(pixel).w*(1.-smoothstep(.005,.013,blur));
        cap *= smoothstep(.30,.65,shutter);
        cap *= smoothstep(.03,.11,cap);
        let resolved = cap*cap*project_variance(capillary,q,spread);
        variance -= resolved;
        motion += resolved;
        pitch = mix(pitch,.005,cap);
    }
    let shallow_rate = select(vec2f(2.10,1.30),vec2f(1.63,.98),MS_WATER_QUALITY>=2);
    let deep_rate = select(vec2f(1.62,1.05),vec2f(1.42,.73),MS_WATER_QUALITY>=2);
    let rate = mix(shallow_rate,deep_rate,deep);
    let spacing = sqrt(rate*rate*motion+(.42*pitch)*(.42*pitch)+.1225*variance);
    let width = mix(select(.66,.84,MS_WATER_QUALITY>=2),1.05,deep);
    let width2 = variance*(width*width)/(spacing*spacing);
    let reach = packet(origin,vec2f(0.),20.48,vec2f(2.,8.),0.)*(RIPPLE_STRENGTH+frame.rain);
    let tilt = bend_ray(reach,light,q);
    return gather_beam(origin-column*tilt,spacing,column/spacing,width2,light,q-tilt,reach,fine,cap)-1.;
}

fn caustic(bed: vec3f, column: f32, pixel: f32) -> f32 {
    if MS_WATER_QUALITY<1 || RIPPLE_STRENGTH<=0. || column<=.001 || pixel>.125 { return 0.; }
    let l = frame.light_direction;
    let contrast = smoothstep(.035,.24,l.y)*(1.-smoothstep(.15,.95,frame.rain))
        *(1.-smoothstep(6.,14.,column))*(1.-smoothstep(.045,.125,pixel));
    if contrast<.001 { return 0.; }
    let light = refracted_light();
    let q = light.xz/light.y;
    let origin = bed.xz+q*column;
    let axis = WAVE_FRAME*l.xz;
    return contrast*focus_beam(WAVE_FRAME*origin,vec3f(axis.x,l.y,axis.y),WAVE_FRAME*q,light.y,column,pixel);
}

fn water_depth(uv: vec2f) -> f32 {
    let pixel = vec2i(clamp(uv*frame.resolution, vec2f(0.),frame.resolution-1.));
    return textureLoad(opaque_depth,pixel,0);
}

// The opaque scene has an unfilterable binding. Reconstruct the bilinear
// footprint explicitly, clamping both neighbours independently at the border.
fn water_scene(uv: vec2f) -> vec3f {
    let size = vec2i(textureDimensions(opaque_color));
    let coord = uv*vec2f(size)-.5;
    let p = vec2i(floor(coord));
    let a = clamp(p,vec2i(0),size-1);
    let b = clamp(p+1,vec2i(0),size-1);
    let f = fract(coord);
    let top = mix(textureLoad(opaque_color,a,0),textureLoad(opaque_color,vec2i(b.x,a.y),0),f.x);
    let bottom = mix(textureLoad(opaque_color,vec2i(a.x,b.y),0),textureLoad(opaque_color,b,0),f.x);
    return mix(top.rgb,bottom.rgb,f.y);
}

fn opaque_point(uv: vec2f) -> vec3f {
    let depth = water_depth(uv);
    let clip = vec4f(uv*vec2f(2.,-2.)+vec2f(-1.,1.)-frame.jitter,max(depth,1.e-7),1.);
    let view = frame.projection_inverse * clip;
    return (frame.view_inverse * vec4f(view.xyz/max(view.w,1.e-7),0.)).xyz;
}

fn water_uv(clip: vec4f) -> vec2f {
    return (clip.xy/max(clip.w,1.e-5)+frame.jitter)*vec2f(.5,-.5)+.5;
}

fn water_z(depth: f32) -> f32 {
    return 1./max(.0000001,frame.projection_inverse[2].w*depth+frame.projection_inverse[3].w);
}

fn edge_distance(uv: vec2f) -> f32 {
    let d = min(uv,1.-uv);
    return min(d.x,d.y);
}

fn border(uv: vec2f) -> vec2f {
    return vec2f(1.-abs(1.-abs(uv.x)),uv.y);
}

fn texel_center(uv: vec2f) -> vec2f {
    return (floor(uv*frame.resolution)+.5)/frame.resolution;
}

fn inside(q: vec3f) -> bool {
    return q.z>0. && all(q.xy>vec2f(.001)) && all(q.xy<vec2f(.999));
}

// A missed reflection can pass behind a canopy. Search the narrow gaps in
// screen space, then reject any candidate that is on the wrong side of the
// ray. The top of the screen is y=0 here and depth decreases towards the sky.
fn bank_gap(source: vec3f, segment: vec3f, witness: f32, prev_depth: f32,
            start: vec3f, slope_w: f32, travel: f32, offset: f32) -> vec4f {
    if segment.z>-.000001 || prev_depth==0. { return vec4f(0.); }
    var point = texel_center(border(source.xy+segment.xy*witness));
    var d = select(0.,water_depth(point),witness>0.);
    if prev_depth>=source.z && (d>0. || witness==0.) {
        let positions = vec4f(.62,.74,.84,.93);
        let offsets = vec4f(-.013,.008,-.006,.012)*(frame.resolution.y/frame.resolution.x);
        let x = source.x+segment.x*positions+offsets;
        let y = source.y+segment.y*positions;
        let depths = vec4f(water_depth(vec2f(x.x,y.x)),water_depth(vec2f(x.y,y.y)),
                           water_depth(vec2f(x.z,y.z)),water_depth(vec2f(x.w,y.w)));
        let miss = abs((depths-source.z)/segment.z-positions)
            +4.*(step(vec4f(source.z),depths)+step(depths,vec4f(0.)));
        let a = select(1,0,miss.x<miss.y);
        let b = select(3,2,miss.z<miss.w);
        let i = select(b,a,miss[a]<miss[b]);
        let q = vec2f(x[i],y[i]);
        if miss[i]<abs((d-source.z)/segment.z-witness) && miss[i]<.25 && edge_distance(q)>0. {
            point = texel_center(q);
            d = water_depth(point);
        }
    }
    if d<=0. || d>=source.z { return vec4f(0.); }
    let crossing = source.xy+segment.xy*((d-source.z)/segment.z);
    let gap = (crossing-point)*vec2f(frame.resolution.x/frame.resolution.y,1.);
    var confidence = 1.-smoothstep(.004,select(.064,.072,crossing.y<0.),length(gap));
    if confidence<=0. || crossing.x<0. || crossing.x>1. || crossing.y>1.
        || (crossing.y>0. && water_depth(crossing)<source.z) { return vec4f(0.); }
    if crossing.y<0. {
        let inward = texel_center(vec2f(crossing.x,-crossing.y));
        let other = water_depth(inward);
        let diff = abs(water_z(other)/water_z(d)-1.);
        confidence *= 1.-smoothstep(.035,.16,diff);
        if other<=0. || other>=source.z || confidence<=0. { return vec4f(0.); }
        point = inward;
        d = other;
    }
    let along = (water_z(d)-water_z(source.z))/slope_w;
    if opaque_point(point).y<start.y || along<=0. || along>travel { return vec4f(0.); }
    return vec4f(point,confidence,offset+along);
}

// lib/water.glsl rvTraceCore, in reversed depth. Walk the projected segment
// four samples at a time and refine just the first crossing. The result is
// the hit UV, silhouette confidence, and distance travelled in metres.
fn trace_water(origin: vec3f, ray: vec3f, screen: vec2f, bed: bool, horizontal: bool) -> vec4f {
    let projection = frame.projection*frame.view;
    let a = projection*vec4f(origin,1.);
    let b = projection*vec4f(ray,0.);
    let near_z = water_z(1.);
    let bank = horizontal && frame.dimension==0 && MS_WATER_QUALITY>=1 && b.w>.08 && a.w>=near_z;
    let margin = select(.10,0.,bed);
    var offset = 0.;
    var uv = screen;
    if a.w<near_z {
        if b.w<=.00001 { return vec4f(0.); }
        offset = (near_z-a.w)/b.w;
        uv = water_uv(a+b*offset);
        if uv.y<0. || uv.y>1. || uv.x < -margin || uv.x>1.+margin { return vec4f(0.); }
    }
    let start = a+b*offset;
    let z0 = start.w;
    var travel = select(frame.far*1.18,min(frame.far,22.),bed)-offset;
    if b.w<0. { travel = min(travel,(near_z-z0)/b.w); }
    if travel<=0. { return vec4f(0.); }
    let end_clip = start+b*travel;
    let source = vec3f(uv,saturate(start.z/z0));
    var segment = vec3f(water_uv(end_clip),end_clip.z/max(.00001,end_clip.w))-source;
    let edge = (select(uv,1.-uv,segment.xy>=vec2f(0.))+vec2f(margin,0.))
        /max(abs(segment.xy),vec2f(.0000001));
    let cover = min(1.,min(edge.x,edge.y)*.99999);
    segment *= cover;
    let leg = length(segment.xy*frame.resolution);
    if leg<1.25 && z0>.25 { return vec4f(0.); }
    let budget = vec3f(8.,26.,42.)[MS_WATER_QUALITY]*select(1.,.54,bed);
    let count = min(ceil(budget),max(3.,ceil(leg*.48)));
    let front = select(1.,source.z,b.w>=0.);
    var lo = 0.;
    var hi = 0.;
    var prev_depth = source.z;
    var scene_z = 0.;
    var witness = 0.;
    for(var i=1;i<=42;i+=4) {
        if f32(i)>count { break; }
        let s = min(vec4f(1.),(f32(i)+vec4f(0.,1.,2.,3.))/count);
        let h = s*select(.69+.31*s,.34+.66*s,bed);
        let z = source.z+segment.z*h;
        let samples = vec4f(water_depth(border(source.xy+segment.xy*h.x)),
                            water_depth(border(source.xy+segment.xy*h.y)),
                            water_depth(border(source.xy+segment.xy*h.z)),
                            water_depth(border(source.xy+segment.xy*h.w)));
        let good = select(vec4<bool>(false),(samples < vec4f(front)),(samples > max(z,vec4f(0.))));
        if any(good) {
            let j = select(select(select(3,2,good.z),1,good.y),0,good.x);
            hi = h[j];
            scene_z = samples[j];
            if j>0 { lo = h[j-1]; prev_depth = samples[j-1]; }
            break;
        }
        if bank {
            let seen = select(vec4f(0.),h,samples<vec4f(front));
            witness = max(witness,max(max(seen.x,seen.y),max(seen.z,seen.w)));
        }
        lo = h.w;
        prev_depth = samples.w;
    }
    if hi==0. {
        if bank { return bank_gap(source,segment,witness,prev_depth,origin,b.w,travel,offset); }
        return vec4f(0.);
    }
    var probe = source+segment*hi;
    for(var j=0;j<7;j++) {
        if j>=3+2*MS_WATER_QUALITY { break; }
        let mid = (lo+hi)*.5;
        let p = source+segment*mid;
        let depth = water_depth(border(p.xy));
        if depth>p.z && depth<front && depth>0. {
            hi = mid;
            scene_z = depth;
            probe = p;
        } else {
            lo = mid;
            prev_depth = depth;
        }
    }
    let z = water_z(probe.z);
    let object_z = water_z(scene_z);
    let bracket = abs(z-water_z(source.z+segment.z*lo));
    let error = (z-object_z)/(.25+z*.026+bracket);
    var reject = 1.;
    if !bed && b.w>=0. && prev_depth>0. {
        reject = .035;
        if ray.y>.16 && b.w>.02 && error>.85 {
            let vanishing = water_uv(b);
            if edge_distance(vanishing)>0. && water_depth(vanishing)<=0. {
                let reveal = (water_z(prev_depth)-z)/max(.35,z*.05+bracket);
                reject = mix(.035,smoothstep(.7,7.,reveal),smoothstep(.16,.30,ray.y));
            }
        }
    }
    var confidence = (1.-reject*smoothstep(.85,2.7,error))
        *smoothstep(-.094,-.002,min(probe.x,1.-probe.x))
        *smoothstep(0.,.024,select(min(probe.y,1.-probe.y),1.-probe.y,bank));
    if bed {
        confidence = (1.-smoothstep(.38,1.9,error))*smoothstep(0.,.045,edge_distance(probe.xy));
    }
    let u = hi*cover;
    var distance_m = travel*u*z0/max(.001,mix(end_clip.w,z0,u));
    if b.w>.05 { distance_m = min(distance_m,(object_z-z0)/b.w); }
    var sample_uv = border(probe.xy);
    if bank && prev_depth>source.z {
        let centre = texel_center(sample_uv);
        if water_depth(centre)==scene_z { sample_uv=centre; }
    }
    return vec4f(sample_uv,confidence,offset+max(0.,distance_m));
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

fn water_safe(v: vec3f) -> vec3f {
    return v*inverseSqrt(max(dot(v,v),1.e-10));
}

fn water_environment(ray: vec3f, sky: f32) -> vec3f {
    var scene = vec3f(0.);
    var weight = 0.;
    let direction = frame.projection*(frame.view*vec4f(ray,0.));
    if frame.dimension==0 && direction.w>.01 {
        let uv = water_uv(direction);
        if edge_distance(uv)>0. && water_depth(uv)<=0. {
            let disc = select(smoothstep(.99928,.99980,dot(ray,frame.light_direction)),0.,frame.eye_in==1u);
            scene = water_scene(uv);
            weight = (1.-disc)*smoothstep(0.,.04,edge_distance(uv));
            if weight>=1. { return scene; }
        }
    }
    let environment = reflected_sky(ray);
    return mix(environment*(.002+.998*smoothstep(.08,.86,sky)),scene,weight);
}

// The normal quality preset samples the reflected cone at its intersection.
// At a silhouette keep only neighbours on the same surface.
fn angular_filter(hit: vec4f, centre: vec3f, n: vec3f, v: vec3f, variance: f32) -> vec3f {
    let z = water_z(water_depth(hit.xy));
    let nv = saturate(dot(v,n));
    let tangent = water_safe(v-n*nv);
    let tilt = tangent*nv+n*sqrt(max(0.,1.-nv*nv));
    let projected = frame.projection*(frame.view*vec4f(tilt,0.));
    let ndc = hit.xy*vec2f(2.,-2.)+vec2f(-1.,1.)-frame.jitter;
    let delta = (projected.xy-ndc*projected.w)*(hit.w/max(.001,z));
    let duv = delta*vec2f(1.,-1.)*sqrt(3.*variance);
    var sum = 4.*centre;
    var weight = 4.;
    for(var i=0;i<2;i++) {
        let uv = hit.xy+select(-duv,duv,i==0);
        if edge_distance(uv)<=0. { continue; }
        let diff = abs(water_z(water_depth(uv))-z);
        let w = 1.-smoothstep(.06,.21,diff/max(1.,z));
        if w>0. { sum += w*water_scene(uv); weight += w; }
    }
    return sum/weight;
}

fn reflected_air(start: vec3f, v: vec3f, n: vec3f, face: vec3f,
                 screen: vec2f, sky: f32, variance: f32) -> vec3f {
    let raw = reflect(-v,n);
    let ray = normalize(raw+face*max(0.,.001-dot(raw,face)));
    let hit = trace_water(start,ray,screen,false,face.y>.85);
    var history = vec4f(0.);
    let direction = frame.projection*(frame.view*vec4f(ray,0.));
    if frame.dimension==0 && MS_WATER_QUALITY>=1 && face.y>.9 && direction.w>.1 {
        let at = frame.projection*(frame.view*vec4f(start+ray*hit.w,1.));
        let gap = length((water_uv(at)-hit.xy)*frame.resolution);
        let blocked = select(smoothstep(3.,9.,gap),1.,hit.z<.001);
        if blocked>0. {
            history = hidden_bank(start,ray,sky);
            history.a *= blocked;
            if history.a>=.999 { return history.rgb; }
        }
    }
    var radiance = vec3f(0.);
    var weight = 0.;
    if hit.z>.001 {
        radiance = water_scene(hit.xy);
        if MS_WATER_QUALITY==1 { radiance = angular_filter(hit,radiance,n,v,variance); }
        if frame.dimension==0 { radiance = aerial(radiance,start,ray,hit.w,0.,sky,false); }
        weight = hit.z;
    }
    if history.a>0. {
        let current = weight*(1.-history.a);
        weight = current+history.a;
        radiance = (radiance*current+history.rgb*history.a)/weight;
    }
    if weight>=.999 { return radiance; }
    // Horizon exposes a planar view of the terrain in place of Iris's
    // light-view colour payload. Use it only for the uncovered fraction.
    if frame.has_reflection==1u && face.y>.85 && ray.y>0. && sky>.12
        && abs(start.y+frame.camera_position.y-frame.water_plane)<.75 {
        let mirror_uv = screen+(frame.view*vec4f(face-n,0.)).xy*vec2f(.48,-.48);
        if edge_distance(mirror_uv)>0. {
            let mirror = textureSampleLevel(reflection,reflection_sampler,mirror_uv,0.);
            let coverage = (1.-weight)*mirror.a;
            if coverage>0. {
                radiance = (radiance*weight+mirror.rgb*coverage)/(weight+coverage);
                weight += coverage;
                if weight>=.999 { return radiance; }
            }
        }
    }
    return mix(water_environment(ray,sky),radiance,weight);
}

// Visible-area Gaussian quadrature over the unresolved slope distribution.
// Premultiply each facet's radiance by its own Fresnel response, retaining
// the integrated reflectance in alpha for the transmitted contribution.
fn reflected_patch(start: vec3f, v: vec3f, n: vec3f, face: vec3f,
                   screen: vec2f, sky: f32, variance: f32, nv: f32) -> vec4f {
    if MS_WATER_QUALITY!=2 {
        let sample_light = reflected_air(start,v,n,face,screen,sky,variance);
        return vec4f(sample_light,1.)*fresnel(nv,AIR_WATER);
    }
    let axis = water_safe(v-n*nv)*sqrt(3.*variance);
    let taps = select(1,3,variance>.000012);
    var integrated = vec4f(0.);
    var total = 0.;
    for(var i=0;i<3;i++) {
        if i>=taps { break; }
        var facet = n;
        if i>0 {
            facet = normalize(n+select(-axis,axis,i==1));
            if dot(reflect(-v,facet),face)<0. { continue; }
        }
        let cosine = saturate(dot(v,facet));
        let weight = select(1.,4.,i==0)*cosine;
        let sample_light = reflected_air(start,v,facet,face,screen,sky,variance);
        integrated += vec4f(sample_light,1.)*(fresnel(cosine,AIR_WATER)*weight);
        total += weight;
    }
    return integrated/max(.000001,total);
}

// Bound the static displacement independently of the ripples at the edge.
fn shift_uv(uv: vec2f, delta: vec2f, falloff: f32) -> vec2f {
    let edge = select(uv,1.-uv,delta>=vec2f(0.));
    return uv+delta*edge/(edge+falloff*abs(delta)+.000001);
}

fn water_bed(start: vec3f, ray: vec3f, face: vec3f, uv: vec2f, initial: vec3f,
             pixel: f32, m: Medium, sun: f32, side: f32) -> vec3f {
    let max_column = .76/max(side,.001);
    var column = min(max_column,max(0.,dot(start-initial,face)));
    let inv_cos = 1./max(.12,-dot(ray,face));
    var path = min(column*inv_cos,16.);
    let still = refract(normalize(start),face,AIR_WATER);
    let still_inv_cos = 1./max(.12,-dot(still,face));
    let projection = frame.projection*frame.view;
    let origin = projection*vec4f(start,1.);
    let bent = projection*vec4f(ray,0.);
    let planar_ray = projection*vec4f(still,0.);
    var bed_uv = uv;
    var bed = initial;
    for(var i=0;i<2;i++) {
        if i>0 && MS_WATER_QUALITY!=2 { break; }
        let dest = origin+bent*min(path,7.);
        if dest.w<=0. { break; }
        let candidate = water_uv(dest);
        var sample_uv = shift_uv(uv,candidate-uv,2.4);
        if MS_WATER_QUALITY>=1 {
            let planar = origin+planar_ray*min(7.,column*still_inv_cos);
            if planar.w<=0. { break; }
            let flat_uv = water_uv(planar);
            let contrast = 1.+.66*smoothstep(.2,1.7,origin.w);
            sample_uv = shift_uv(shift_uv(uv,flat_uv-uv,2.4),(candidate-flat_uv)*contrast,1.6);
        }
        let point = opaque_point(sample_uv);
        let thickness = dot(start-point,face);
        if thickness<=0. || (bent.w>0. && (projection*vec4f(point,1.)).w<origin.w) { break; }
        bed_uv = sample_uv;
        bed = point;
        column = min(max_column,thickness);
        path = min(column*inv_cos,16.);
    }
    var color = water_scene(bed_uv);
    if MS_WATER_QUALITY>=1 && side<.98 && path>.035 {
        let hit = trace_water(start,ray,uv,true,false);
        if hit.z>.001 {
            let point = opaque_point(hit.xy);
            let thickness = dot(start-point,face);
            let confidence = hit.z*smoothstep(0.,.035,thickness)*(1.-side);
            color = mix(color,water_scene(hit.xy),confidence);
            column = mix(column,max(0.,thickness),confidence);
            path = mix(path,min(22.,hit.w),confidence);
            bed = mix(bed,point,confidence);
        }
    }
    if MS_WATER_QUALITY>=1 && column<14. && sun>.01 {
        let focus = caustic(bed+frame.camera_position,column,pixel);
        let ballistic = m.beam_fraction*exp(-PHASE_G*m.scatter*(column/refracted_light().y));
        color *= 1.+ballistic*focus;
    }
    return water_path(color,m,path,0.,column,ray)*AIR_WATER*AIR_WATER;
}

// A close shadow covers only a fraction of a refracted path. Sample the
// visible beam at equal intervals of integrated optical depth.
fn path_visibility(surface: vec3f, ray: vec3f, path: f32, extinction: f32, local: f32) -> f32 {
    if frame.dimension!=0 || frame.rain>=.999 || frame.shadow_distance<=0. { return local; }
    let sun = refracted_light();
    let step_xz = ray-sun*(ray.y/sun.y);
    let reach = (1.-smoothstep(.75,2.5,length(surface)))*smoothstep(.06,.45,path*length(step_xz));
    if reach<=0. { return local; }
    let probes = 2+2*MS_WATER_QUALITY;
    let sigma = extinction*(1.+max(0.,-ray.y)/sun.y);
    let integral = 1.-exp(-sigma*path);
    let start = surface+vec3f(0.,.045,0.)+frame.light_direction*.035;
    var lit = 0.;
    for(var i=0;i<6;i++) {
        if i>=probes { break; }
        let q = (f32(i)+.5)/f32(probes);
        let t = -log(1.-q*integral)/sigma;
        let uvz = shadow_position(start+step_xz*t);
        if any(abs(uvz-.5)>vec3f(.499)) { lit += 1.; }
        else { lit += textureSampleCompareLevel(shadow_map,shadow_sampler,uvz.xy,uvz.z); }
    }
    return mix(local,lit*cloud_visibility(surface)/f32(probes),reach);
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
    let bent = refract(-v,n,eta);
    let tint = pow(max(vec3f(0.),input.tint.rgb),vec3f(1./2.2));
    var m = water_medium(tint,input.light.y,input.light.x,sun);
    set_surface(n,1.,.5);

    if under {
        let raw = reflect(-v,n);
        let reflected = normalize(raw+g*max(0.,.001-dot(raw,g)));
        let hit = trace_water(input.position,reflected,input.screen,false,false);
        let lit = path_visibility(input.position,reflected,mix(80.,hit.w,hit.z),m.extinction.g,sun);
        m = water_medium(tint,input.light.y,input.light.x,lit);
        var inside_color = water_path(water_scene(hit.xy),m,hit.w,0.,max(0.,-reflected.y*hit.w),reflected);
        if hit.z<.999 {
            let far_color = water_path(vec3f(0.),m,80.,0.,max(0.,-reflected.y*80.),reflected);
            inside_color = mix(far_color,inside_color,hit.z);
        }
        let f = fresnel(mu,IOR);
        if f>=1. { return Surface(vec4f(inside_color,1.)); }
        let through = trace_water(input.position,bent,input.screen,false,false);
        var air = water_scene(through.xy);
        if through.z>0. && frame.dimension==0 { air = aerial(air,input.position,bent,through.w,0.,input.light.y,false); }
        if through.z<.999 { air = mix(water_environment(bent,input.light.y),air,through.z); }
        return Surface(vec4f(mix(air*IOR*IOR,inside_color,f),1.));
    }

    let front = opaque_point(input.screen);
    if length(input.position)<2.5 && side<.01 {
        let column = dot(input.position-front,g);
        let path = min(16.,max(0.,column)/max(.12,-dot(bent,g)));
        let lit = path_visibility(input.position,bent,path,m.extinction.g,sun);
        m = water_medium(tint,input.light.y,input.light.x,lit);
    }
    let beam = max(m.beam_fraction.g,sun)*smoothstep(-.09,.12,frame.sun_direction.y)*(1.-side);
    let transmitted = water_bed(input.position,bent,g,input.screen,front,pixel,m,beam,side);
    let reflected = reflected_patch(input.position,v,n,g,input.screen,input.light.y,variance,mu);
    let result = transmitted*(1.-reflected.a)+reflected.rgb+glitter(v,n,variance,sun,SOLAR_RADIUS);
    let foam = m.sky+direct_light()*(sun*max(dot(g,frame.light_direction),0.));
    let aeration = saturate(.19*spray+.17*bubbles);
    return Surface(vec4f(mix(result,foam*.72,aeration),1.));
}
