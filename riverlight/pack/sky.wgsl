// Riverlight 1.0 lib/sky.glsl. Each green texel stores the red value
// of the next vertical slice of the 512-square weather lattice.
fn volume_noise(p: vec3f) -> f32 {
    let tile = floor(p);
    let f = smoothstep(vec3f(0.),vec3f(1.),fract(p));
    let coordinate = tile.xz+vec2f(37.,149.)*tile.y;
    let lattice = coordinate-512.*floor(coordinate/512.);
    let data = cloud_field((lattice+f.xz+.5)/512.);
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
    let r2 = angle*92500.;
    let limb = .47+.53*sqrt(max(0.,1.-r2));
    let disc = (1.-smoothstep(1.-edge,1.+edge,r2))*limb;
    let glow = .00067/(.00015+angle)+.0032/(.0025+angle);
    let sunrise = smoothstep(0.,.163,sun.y);
    let sun_rgb = mix(vec3f(1.,.174,.025),vec3f(1.,.942,.828),smoothstep(-.013,.361,sun.y));
    var radiance = sun_rgb * smoothstep(-.009,.014,sun.y)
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

const CLOUD_FOLD = mat3x3f(1.,.5,0., -.45,1.,.28, 0.,-.5,1.);
const CLOUD_CURL = mat3x3f(.75,.5,-.5, -.31,.84,.46, .75,-.25,.75);

fn cloud_mass(p: vec3f, erosion: f32, fair: f32) -> f32 {
    var shape = cloud_shape(p)+erosion;
    let threshold = select(vec2f(-.169,-.103),vec2f(-.206,-.139),CLOUD_STEPS>=22);
    if shape<mix(threshold.x,threshold.y,fair) { return 0.; }
    shape += mix(.205,.13,fair)*(volume_noise(p/32.)-.5);
    let drift = frame.time*(512./3600.);
    shape += mix(.106,.068,fair)*(volume_noise(CLOUD_FOLD*p/16.+vec3f(0.,0.,drift))-.5);
    if CLOUD_STEPS>=22 {
        shape += .072*(volume_noise(CLOUD_CURL*p/8.+vec3f(drift,0.,0.))-.5);
    }
    return smoothstep(mix(-.012,-.003,fair),mix(.126,.179,fair),shape);
}

fn cloud_occluder(p: vec3f, moisture: f32) -> f32 {
    // The final noise term spans [-.103, .103]. Outside this interval
    // the ramp is saturated even before the extra volume lookup.
    let broad = cloud_shape(p)+moisture;
    if broad<=-.117001 { return 0.; }
    if broad>=.241001 { return 1.; }
    let shape = broad+.206*(volume_noise(p/32.)-.5);
    return smoothstep(-.014,.138,shape);
}

// Resolve the rim close to the scattering point and carry both light lobes
// through the coarser density field on the path towards the sun or moon.
fn sun_visibility(p: vec3f, light: vec3f, density: f32, fair: f32, moisture: f32) -> f32 {
    var optical = .39*density;
    if CLOUD_STEPS>=14 {
        optical += .84*cloud_occluder(p+light*14.,moisture);
        optical += 1.37*cloud_occluder(p+light*43.,moisture);
        let reach = 1.-smoothstep(.74,1.,fair);
        if reach>0. {
            optical += 2.*reach*cloud_occluder(p+light*104.,moisture);
            if CLOUD_STEPS>=22 {
                optical += 1.54*reach*cloud_occluder(p+light*206.,moisture);
            }
        }
    } else {
        optical += 1.32*cloud_occluder(p+light*23.,moisture);
        optical += 2.04*cloud_occluder(p+light*85.,moisture);
    }
    let lobes = mix(vec2f(1.75,.134),vec2f(.205,.89),fair);
    let extinction = mix(vec2f(3.17,.48),vec2f(2.12,1.08),fair);
    return dot(lobes,exp2(-optical*extinction));
}

// SkyInput gives a direction. Undo terrain.wgsl's view_ray to recover the
// same fixed pixel centre as gl_FragCoord, measured from the bottom left.
fn cloud_jitter(ray: vec3f) -> f32 {
    let clip = frame.projection*(frame.view*vec4f(ray,0.));
    let pixel = floor((.5*clip.xy/max(clip.w,1.e-7)+.5)*frame.resolution)+.5;
    return fract(52.982*fract(dot(pixel,vec2f(.06711056,.00583715))));
}

fn cloud_erosion(p: vec3f, elevation: f32, fair: f32) -> f32 {
    if elevation<=.06 { return 0.; }
    let folded = CLOUD_FOLD*p;
    let erosion = .086*(volume_noise(folded/16.)-.5)
        +.060*(volume_noise(CLOUD_CURL*p/8.)-.5)
        +.044*(volume_noise(p/4.)-.5)
        +.026*(volume_noise(folded/2.)-.5);
    return erosion*(1.-.43*fair)*smoothstep(.06,.285,elevation)*(1.-.31*elevation);
}

fn march_clouds(background: vec3f, air: vec3f, ray: vec3f, layer: CloudLayer) -> vec3f {
    if layer.fade<=0. { return background; }
    let fair = layer.fair;
    let distance_m = layer.finish-layer.start;
    // Integrate by physical distance. A grazing ray spans up to seven layer
    // thicknesses, for up to 224 samples on the 32-step original profile.
    let steps = clamp(distance_m/layer.depth,1.,mix(7.,4.3,fair))*f32(CLOUD_STEPS);
    let step_m = distance_m/steps;
    var p = layer.base+layer.view*(layer.start+(.40+.20*cloud_jitter(ray))*step_m);
    let erosion = cloud_erosion(layer.base+layer.view*840.,abs(ray.y),fair);
    let noon = smoothstep(.299,.637,frame.sun_direction.y);
    let rim_day = smoothstep(-.098,.096,frame.sun_direction.y);
    let rim_color = (1.-fair)*vec3f(2.40,2.19,1.64)*(1.-.876*noon)*(1.-frame.rain);
    let extinction = mix(.108,.065,fair)*step_m;
    var transmission = 1.;
    var scattered = vec3f(0.);
    for(var i=0;i<224;i++) {
        if i>=i32(steps) { break; }
        let mass = cloud_mass(p,erosion+layer.moisture,fair);
        if mass>.003 {
            let visibility = sun_visibility(p,layer.light,mass,fair,layer.moisture);
            let height = saturate(p.y/CLOUD_DEPTH);
            var source = layer.ambient*(.736+height*mix(.991,.67,fair))+layer.direct*visibility;
            let rim = max(0.,visibility-.59)*(1.-mass)*rim_day;
            source += rim_color*rim;
            let alpha = 1.-exp2(-extinction*mass);
            scattered += source*(transmission*alpha);
            transmission *= 1.-alpha;
            if transmission<.018 { break; }
        }
        p += layer.view*step_m;
    }
    let integrated = background*transmission+mix(air*(1.-transmission),scattered,layer.haze);
    return mix(background,integrated,layer.fade);
}

fn sky(input: SkyInput) -> vec4f {
    let ray = input.direction;
    if frame.dimension==-1 { return vec4f(dimension_sky(ray),1.); }
    if frame.dimension==1 { return vec4f(dimension_sky(ray)+.66*stars(ray),1.); }
    let air = atmosphere(ray);
    let bodies = celestial(ray);
    if CLOUD_STEPS<=0 { return vec4f(air+bodies,1.); }
    let origin = cloud_origin();
    let background = ice_veil(air,ray,origin)+bodies;
    return vec4f(march_clouds(background,air,ray,cloud_layer(ray,origin)),1.);
}
