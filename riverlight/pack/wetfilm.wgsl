// Riverlight 1.0, lib/wetfilm.glsl. Albedo is linear and gloss is one
// minus perceptual roughness. Coverage blends the base F0 toward 0.02037.
struct WetFilm {
    albedo: vec3f,
    gloss: f32,
    normal: vec3f,
    coverage: f32,
}

fn wet_drenched(a: vec3f) -> vec3f {
    // Hemispherical interface reflectance, including the internal returns.
    let outside = .066406;
    let inside = .474591;
    return a*((1.-outside)*(1.-inside))/max(vec3f(.001),1.-inside*a);
}

// The envelope travels at the group velocity, the crests at phase velocity.
// Each 15-impact sequence repeats exactly at the frame clock's one-hour wrap.
fn wet_drops(pos: vec2f, period: f32, diameter: f32, mode: vec3f) -> vec2f {
    let grid = pos/diameter;
    let seed = cloud_field((floor(grid)+.5)/512.).rg;
    let phase = frame.time/period+seed.x;
    let age = fract(phase);
    let centre = .5+.36*(fract(seed.yx+(floor(phase)%15.)*vec2f(.618034,.414214))-.5);
    let offset = (fract(grid)-centre)*diameter;
    let r = length(offset);
    let travel = age*period;
    let column = (r-travel*mode.z)/(.0075+.017*travel);
    let fade = (1.-smoothstep(.27*diameter,.318*diameter,r))
        *smoothstep(0.,.067,age)*(1.-age)*(1.-age);
    let shape = sin(r*mode.x-travel*mode.y)*exp2(-.94*column*column);
    return offset*(shape*fade*inverseSqrt(max(.000002,r*r)));
}

fn wet_slope(xz: vec2f, pixel: f32, rain: f32) -> vec2f {
    let slow = 1.-smoothstep(.0052,.0118,pixel);
    var slope = slow*wet_drops(xz,.4,.36,vec3f(241.66097,52.00721,.226546));
    if pixel<.0069 {
        let quick = 1.-smoothstep(.0025,.0069,pixel);
        let turn = mat2x2f(.8,.6,-.6,.8);
        let b = wet_drops(turn*xz+8.7,1./3.75,.285,vec3f(418.87902,95.04418,.261519))*turn;
        slope += .85*quick*b;
    }
    return slope*rain*(.112*RIPPLE_STRENGTH);
}

fn wet_film(input: MaterialInput, albedo: vec3f, gloss: f32, n: vec3f) -> WetFilm {
    let dry = WetFilm(albedo,gloss,n,0.);
    if max(frame.wetness,frame.rain)<.001 || frame.dimension!=0
        || frame.precipitation!=1u || frame.eye_in!=0u { return dry; }
    let id = input.material;
    if id!=4u && id!=5u && (id<10u || id>15u) && (id<29u || id>43u) { return dry; }

    let face = input.normal;
    let sky = smoothstep(.63,.985,input.light.y);
    let moisture = 1.-(1.-frame.wetness)*(1.-.72*frame.rain);
    let saturation = moisture*sky*smoothstep(-.32,.24,face.y);
    if saturation<=.001 { return dry; }

    let turf = id==10u || id==33u || id==34u || id==41u || id==42u;
    let soil = id==11u || id==5u || (id>=29u && id<=32u) || id==35u || id==43u;
    let bark = id==13u;
    let planks = id==14u;
    let world = frame.camera_position+input.position;
    let u = world.xz+world.y*vec2f(.267,-.347);
    let detail = cloud_field((mat2x2f(.6,-.8,.8,.6)*u)/9.7);
    let micro = detail.b-.486;
    let upward = saturate(face.y);
    var runoff = .30+.70*upward;
    var absorption = .65;
    if turf { absorption = .80; }
    if soil { absorption = 1.; }
    if planks { absorption = .76; }

    var fill = 0.;
    if bark {
        absorption = .85;
        let groove = mat2x2f(.8,-.6,.6,.8)*world.xz+world.y*vec2f(.032,-.019);
        let channel = cloud_field(groove/4.7).b;
        runoff = mix(.28+.54*smoothstep(.28,.65,channel),1.,upward);
    } else if id!=15u && face.y>.989 && saturation>.36 {
        // Only level surfaces can pool. Litter and ores take a film alone.
        let basin = cloud_field(u/36.);
        let bed = .62*basin.b+.24*detail.b+.14*detail.a;
        let depression = bed+.041*(1.-saturate(dot(n,face)));
        // Split the six native outcrop sprites by the wet_rock tag.
        var threshold = select(.578,.608,id==4u && (input.tags&1u)!=0u);
        if planks { threshold = .626; }
        if soil { threshold = .636; }
        if turf { threshold = .740; }
        threshold += .24*(1.-saturation);
        let levelness = smoothstep(.989,.9994,face.y);
        let retention = levelness*smoothstep(threshold-.025,threshold+.028,depression);
        fill = retention*select(1.,.46,turf)*smoothstep(.36,.96,saturation);
    }

    let damp = saturate(saturation*runoff*(1.08+.5*micro));
    let color = mix(albedo,wet_drenched(saturate(albedo)),mix(absorption*damp,1.,fill));
    let coat = damp*select(select(.83,.63,soil),.38,turf);
    let wet_rough = select(select(select(.30,.36,bark),.43,soil),.58,turf);
    let rough = 1.-gloss;
    let alpha = mix(rough*rough,min(wet_rough*wet_rough,rough*rough),coat);
    let rain = frame.rain*sky;
    let puddle = .112+.062*rain;
    let smoothness = 1.-sqrt(max(0.,mix(alpha,puddle*puddle,fill)));
    var coated = mix(n,face,.17*coat);
    if fill>.001 {
        var ripple = vec2f(0.);
        if rain>.01 && RIPPLE_STRENGTH>0. {
            let d = max(.01,length(input.position));
            let pixel = 2.*d/(frame.resolution.y*abs(frame.projection[1].y)*max(.15,abs(input.position.y)/d));
            if pixel<.0118 { ripple = wet_slope(world.xz,pixel,rain); }
        }
        coated = mix(coated,vec3f(-ripple.x,1.,-ripple.y),fill);
    }
    let normal = coated*inverseSqrt(max(dot(coated,coated),1.e-10));
    return WetFilm(color,smoothness,normal,mix(coat,1.,fill));
}
