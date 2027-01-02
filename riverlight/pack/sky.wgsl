override SUN_RADIUS: f32 = 1.;

fn volume_noise(p: vec3f) -> f32 {
    let tile = floor(p);
    let f = smoothstep(vec3f(0.),vec3f(1.),fract(p));
    let data = cloud_field((tile.xz + vec2f(37.,149.)*tile.y + f.xz + .5)/512.);
    return mix(data.r,data.g,f.y);
}

fn stars(ray: vec3f) -> vec3f {
    var uv = ray.xz / dot(abs(ray),vec3f(1.));
    if ray.y<0. { uv = (1.-abs(uv.yx))*(2.*step(vec2f(0.),uv)-1.); }
    let cells = uv*158.+vec2f(37.5,145.5);
    let seed = cloud_field((floor(cells)+.5)/512.);
    let point = fract(seed.yx*vec2f(17.37,83.19)+seed.zw);
    let delta = fract(cells)-(.18+.64*point);
    let intensity = max(0.,seed.r*18.-17.);
    return mix(vec3f(.53,.74,1.),vec3f(1.,.81,.63),seed.g)
        * (intensity*intensity*exp2(-dot(delta,delta)*205.));
}

fn celestial(ray: vec3f) -> vec3f {
    let sun = frame.sun_direction;
    let angle = max(0.,1.-dot(ray,sun));
    let pixel = 2./max(1.,abs(frame.projection[1].y)*frame.resolution.y);
    let edge = clamp(pixel*218.,.009,.72);
    let r2 = angle*92500./max(.00001,SUN_RADIUS*SUN_RADIUS);
    let limb = .47+.53*sqrt(max(0.,1.-r2));
    let disc = select(0.,(1.-smoothstep(1.-edge,1.+edge,r2))*limb,SUN_RADIUS>0.);
    let glow = .00067/(.00015+angle)+.0032/(.0025+angle);
    let sunrise = smoothstep(0.,.163,sun.y);
    let sun_rgb = mix(vec3f(1.,.174,.025),vec3f(1.,.942,.828),smoothstep(-.013,.361,sun.y));
    var radiance = sun_rgb * smoothstep(-.05,.01,sun.y) * SUN_INTENSITY
        * (disc*mix(3.3,73.,sunrise)+glow*mix(.062,1.,sunrise));
    let night = 1.-smoothstep(-.22,-.031,sun.y);
    if night>0. {
        let pole = normalize(vec3f(0.,sun.z,-sun.y));
        let field = vec3f(dot(ray,sun),dot(ray,cross(pole,sun)),dot(ray,pole));
        let band = dot(field,normalize(vec3f(.51,.16,-.84)));
        let dust = cloud_field((field.xz/(1.+abs(field.y)))*2.26+.48);
        let galaxy = exp2(-42.*band*band)*dust.a*dust.b;
        let extinction = exp(-vec3f(.075,.099,.151)/(max(0.,ray.y)+.028));
        radiance += extinction*night*(stars(field)*.61+vec3f(.013,.017,.028)*galaxy);
        if angle>1.999966 {
            let right = cross(sun,pole);
            let luna = vec2f(dot(ray,right),dot(ray,cross(right,-sun)))*205.;
            let radius = length(luna);
            let feather = clamp(pixel*113.,.005,.38);
            let z = sqrt(max(0.,1.-radius*radius));
            let phase = f32(frame.moon_phase)*.78539816;
            let incidence = max(0.,z*cos(phase)-luna.x*sin(phase));
            let terminator = sqrt(max(0.,1.-luna.y*luna.y))*cos(phase);
            var lit = smoothstep(-feather,feather,terminator-luna.x*sign(sin(phase)));
            if frame.moon_phase==0u { lit=1.; }
            if frame.moon_phase==4u { lit=0.; }
            let diffuse = min(1.,2.*incidence/max(.04,incidence+z));
            let rock = cloud_field(luna*.094+.41);
            let albedo = .61+.50*smoothstep(.359,.598,rock.b)+.11*(rock.r-.5);
            let bounce = select(.005,0.,frame.moon_phase==4u);
            let moon = vec3f(.864,.921,1.)*(bounce+lit*(.39+.95*diffuse))*albedo;
            radiance = mix(radiance,moon*night*extinction,1.-smoothstep(1.-feather,1.+feather,radius));
        }
    }
    return radiance*smoothstep(-.002,.001,ray.y)*(1.-frame.rain);
}

fn sky(input: SkyInput) -> vec4f {
    let ray = input.direction;
    if frame.dimension==-1 { return vec4f(dimension_sky(ray),1.); }
    if frame.dimension==1 { return vec4f(dimension_sky(ray)+.66*stars(ray),1.); }
    let light = frame.sun_direction;
    let behind = atmosphere(ray) + celestial(ray);
    if CLOUD_STEPS == 0 || abs(ray.y)<.001 { return vec4f(behind,1.); }
    let heights = (vec2f(448.,571.)-frame.camera_position.y) / ray.y;
    let begin = max(0.,min(heights.x,heights.y));
    let end = min(13000.,max(heights.x,heights.y));
    if begin>=end { return vec4f(behind,1.); }
    let step_m = (end-begin)/f32(CLOUD_STEPS);
    let glow = pow(max(0.,dot(ray,light)),24.);
    let ambient = sky_light();
    let lit = direct_light()*(.63+1.7*glow);
    var transmission = 1.;
    var radiation = vec3f(0.);
    for(var k=0; k<32; k++) {
        if k>=CLOUD_STEPS { break; }
        let p = ray * (begin + (f32(k)+.5)*step_m);
        let y = (p.y + frame.camera_position.y - 448.)/123.;
        let uv = weather_uv(p.xz);
        let field = cloud_field(uv);
        let boundary = .49 + .45*pow(abs(2.*y-1.),2.) - .24*frame.rain;
        if field.b+.2 < boundary { continue; }
        let volume = volume_noise(vec3f(uv.x*256.,y*3.84,uv.y*256.));
        let density = smoothstep(-.075,.16,field.b + .29*(volume-.5)-boundary);
        let opacity = 1. - exp(-density*.065*step_m);
        let sunward = cloud_field(uv + light.xz*(.012*(1.-y))).b;
        let source = ambient*(.53+.67*y) + lit*exp(-4.*max(0.,sunward-boundary)*(1.-y));
        radiation += transmission * opacity * source;
        transmission *= 1.-opacity;
        if transmission < .001 { break; }
    }
    let haze = smoothstep(3300.,13000.,begin);
    return vec4f(mix(radiation + transmission*behind,behind,haze),1.);
}
