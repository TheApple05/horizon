override AIR_SAMPLES: i32 = 8;

// Angais, Riverlight 1.0 lib/aerial.glsl. Integrate the low valley
// layer separately from the much taller aerosol and molecular layers.
fn layer_mean(h: f32, dy: f32, height: f32) -> f32 {
    let span = abs(dy);
    if span<.001 { return exp(-max(0.,h+.5*dy)/height); }
    let low = max(0.,min(h,h+dy));
    let width = clamp(max(h,h+dy),0.,span);
    let x = width/height;
    var mean = 1.-x*(.5-x*(.16666667-x*.04166667));
    if x>=.02 { mean=(1.-exp(-x))/x; }
    return mix(1.,exp(-low/height)*mean,width/span);
}

fn air_phase(mu: f32, g: f32) -> f32 {
    let g2 = g*g;
    let q = 1.+g2-2.*g*mu;
    return (.375*(1.-g2)/(2.+g2))*((1.+mu*mu)*inverseSqrt(q)/q);
}

fn lower_sky(horizon: vec3f, ray: vec3f) -> vec3f {
    let height = frame.camera_position.y-64.;
    if ray.y>=0. || height<=3. { return horizon; }
    let field = max(.105,height/length(vec2f(max(1.,frame.fog_render.y),height)));
    let weight = smoothstep(0.,field,-ray.y)*smoothstep(3.,36.,height);
    let ground = sky_light()*vec3f(.154,.176,.137);
    return mix(horizon,ground,weight*(.46-.28*frame.rain));
}

fn terrain_limit(color: vec3f, ray: vec3f, xz: f32, height: f32, access: f32, primary: bool) -> vec3f {
    let range_m = max(1.,frame.fog_render.y);
    let remaining = range_m-xz;
    if remaining>=68. || access<=.001 { return color; }
    let band = min(.34*range_m,clamp(range_m*(.21-.061*smoothstep(10.,92.,height)),26.,68.));
    let t = 1.-smoothstep(0.,max(1.,band),remaining);
    if t<=0. { return color; }
    var limit = atmosphere(ray);
    if primary && CLOUD_STEPS>0 && remaining<22. && ray.y>.055 {
        let cover = (1.-smoothstep(7.,22.,remaining))*smoothstep(.055,.12,ray.y);
        limit = mix(limit,reflected_weather(ray,limit),cover);
    }
    let horizon = lower_sky(limit,ray);
    let a = max(color,vec3f(0.))+.001;
    let b = max(horizon,vec3f(0.))+.001;
    return max(vec3f(0.),a*exp2(log2(b/a)*(access*t*t))-.001);
}

// Weight shadow visibility by the change in transmission across each
// interval. The tail beyond the map uses the same sky access as the eye.
fn shaft_visibility(ray: vec3f, d: f32, seed: f32, h: f32, background: f32,
                    mist: f32, access: f32, mass: f32) -> f32 {
    if mass<.00005 || frame.shadow_distance<=0. || AIR_SAMPLES==0 { return access; }
    let reach = min(d,.82*frame.shadow_distance);
    let pixel = 2./max(1.,frame.resolution.y*abs(frame.projection[1].y));
    let phi = 6.2831853*seed;
    var spread = vec2f(cos(phi),sin(phi));
    var lit = 0.;
    var previous = 1.;
    var start = 0.;
    for(var i=0;i<18;i++) {
        if i>=AIR_SAMPLES { break; }
        let u = f32(i+1)/f32(AIR_SAMPLES);
        let end = reach*u*(.46+.54*u);
        let mean = layer_mean(h,ray.y*end,21.);
        let next = min(previous,exp(-end*(background+mist*mean)));
        let s = mix(start,end,fract(seed+.61803399*f32(i)));
        let offset = frame.view_inverse[0].xyz*spread.x+frame.view_inverse[1].xyz*spread.y;
        let q = shadow_position(ray*s+offset*(.010+.32*s*pixel));
        var sky = access;
        if all(q>vec3f(0.)) && all(q<vec3f(1.)) {
            sky = textureSampleCompareLevel(shadow_map,shadow_sampler,q.xy,q.z-.0001);
        }
        lit += (previous-next)*sky;
        spread = mat2x2f(-.737369,.67549,-.67549,-.737369)*spread;
        start=end;
        previous=next;
    }
    return saturate((lit+max(0.,mass-(1.-previous))*access)/mass);
}

fn aerial(color: vec3f, origin: vec3f, ray: vec3f, d: f32, seed: f32, sky: f32, primary: bool) -> vec3f {
    let p = ray*d;
    if frame.dimension!=0 {
        let end = frame.dimension==1;
        let visibility = exp2(-select(.027,.0044,end)*max(d-select(2.,3.,end),0.))
            * (1.-smoothstep(.68,select(.98,.99,end),d/max(frame.fog_render.y,1.)));
        return mix(dimension_sky(ray),color,visibility);
    }
    if d<.32 { return color; }
    let h = frame.camera_position.y+origin.y-64.;
    let y = frame.sun_direction.y;
    let golden = (1.-smoothstep(.24,.64,y))*smoothstep(-.09,.12,y);
    let access = smoothstep(10.,205.,240.*sky);
    let exposed = mix(.11,1.,access);
    let rain = frame.rain*access;
    let wet = max(rain,.18*frame.wetness*access);
    let molecular = vec3f(5.621e-6,1.130e-5,2.766e-5)*(d*layer_mean(h,p.y,8000.));
    let aerosol = (exposed*(.00016+.000072*golden)+.00276*rain+.00141*frame.thunder*access)
        *layer_mean(h,p.y,1250.);
    let mist = exposed*(.00017+.000413*golden)+.00130*wet;
    let haze = mix(vec3f(.93,1.,1.09),vec3f(1.),rain)*(aerosol*d);
    let droplets = vec3f(.99,1.,1.01)*(mist*d*layer_mean(h,p.y,21.));
    let tau = molecular+haze+droplets;
    let transmission = exp(-tau);
    let particles = haze*(.94+.045*rain);
    let moisture = droplets*.99;
    let mu = clamp(dot(ray,frame.light_direction),-1.,1.);
    let phase = molecular*(.1875*(1.+mu*mu))+particles*air_phase(mu,.56+.14*rain)
        +moisture*air_phase(mu,.675+.075*rain);
    let diffuse = sky_light()*mix(vec3f(1.),vec3f(1.30,1.,.64),golden*(1.-frame.rain))
        *((.87-.4*frame.thunder)*access)+vec3f(.002,.003,.004)*(1.-access);
    let direct = direct_light()*(1.-smoothstep(.33,.96,frame.rain));
    var visibility = access;
    if dot(direct,vec3f(.2126,.7152,.0722))>.0001 {
        if primary {
            visibility = shaft_visibility(ray,d,seed,h,aerosol+molecular.g/d,mist,access,1.-transmission.g);
        }
        visibility *= cloud_visibility(origin+p*.5);
    }
    let source = (diffuse*(molecular+particles+moisture)+phase*direct*visibility)/max(tau,vec3f(1e-8));
    return terrain_limit(mix(source,color,transmission),ray,length(origin.xz+p.xz),h+p.y,access,primary);
}
