// Angais, Riverlight 1.0 lib/sky.glsl. The clear sky and the inexpensive
// projected weather below are shared by the terrain and the sky. Only the
// main view integrates cloud mass and direct illumination through the layer.

// Reassemble the upper and lower bytes of the integrated atmosphere tables.
// Sun-facing angle occupies the slice axis. Height is sqrt distributed.
fn sky_slice(uv: vec2f) -> vec3f {
    let hi = textureSampleLevel(rl_sky_scattering, rl_sky_scattering_sampler, uv, 0.).rgb;
    let lo = textureSampleLevel(rl_sky_scattering, rl_sky_scattering_sampler, uv + vec2f(.5,0.), 0.).rgb;
    return (256.*hi + lo) / 257.;
}

fn integrated_sky(ray: vec3f, h: f32, angle: f32) -> vec3f {
    let y = saturate((sign(h)*sqrt(abs(h))+.46)/1.46);
    let z = sqrt(min(1.,angle*.5))*27.;
    let plane = min(26.,floor(z));
    let uv = (vec2f(sqrt(max(0.,ray.y))*103., plane*80.+y*79.)+.5) / vec2f(208.,2240.);
    let encoded = mix(sky_slice(uv),sky_slice(uv+vec2f(0.,1./28.)),z-plane);
    return 2.*encoded*encoded;
}

// Broad atmospheric lobes only. The camera resolves the discs separately
// and water integrates the solar disc in the microfacet response.
fn atmosphere(ray: vec3f) -> vec3f {
    let sun = frame.sun_direction;
    let elevation = max(0.,ray.y);
    let angle = max(0.,1.-dot(ray,sun));
    let day = smoothstep(-.19,.145,sun.y);
    let noon = smoothstep(.298,.662,sun.y);
    let horizon = exp2(-9.46*elevation);
    let dusk = 1.-smoothstep(-.055,.118,sun.y);
    let zenith = mix(vec3f(.069,.176,.354),vec3f(.072,.229,.531),noon);
    let lower = mix(vec3f(.894,.586,.307),vec3f(.867,1.039,1.198),noon);
    let ambient = mix(zenith,mix(lower,vec3f(.526,.292,.318),dusk),horizon);
    let broad = 1./(1.+8.3*angle);
    let forward = 1./(1.+40.*angle);
    let low_light = mix(vec3f(1.,.658,.371),vec3f(1.,.356,.17),dusk);
    let solar = mix(low_light,vec3f(.97,.944,.894),noon);
    let intensity = mix(1.,.58,noon)*smoothstep(-.17,.015,sun.y);
    var air = ambient*day;
    air += solar*intensity*(mix(.127,.42,noon)*broad+mix(.72,1.19,noon)*forward);

    let tangent = normalize(sun*vec3f(1.,.266,1.));
    let haze = mix(4.75,23.8,smoothstep(.025,.349,sun.y));
    let aerosol = haze*horizon*(.50+.50*smoothstep(0.,.38,horizon))
        /(1.+9.*(1.-dot(tangent,ray))+1.70*horizon);
    air += mix(vec3f(1.,.692,.352),low_light,dusk)*intensity*(1.-noon)*aerosol;

    let clear = smoothstep(-.21,.29,sun.y)*mix(.738,.966,noon)*(1.-.92*horizon);
    if clear>0. {
        let altitude = sun.y*mix(.228,1.,smoothstep(.33,.82,sun.y));
        let incident = mix(vec3f(40.,32.7,27.1),vec3f(19.2,18.6,16.9),noon);
        air = mix(air,integrated_sky(ray,altitude,angle)*incident,clear);
    }
    var night = mix(vec3f(.0023,.0043,.0116),vec3f(.018,.025,.039),horizon);
    let moon_facing = max(0.,1.+dot(ray,sun));
    let moon_light = .5+.5*cos(f32(frame.moon_phase)*.785398);
    night += moon_light*vec3f(.034,.049,.082)/(1.+24.*moon_facing);
    air += night*((1.-day)*NIGHT_LIGHT);

    let storm = mix(vec3f(.216,.263,.325),vec3f(.325,.373,.429),elevation)
        *((.041+.959*day)*(1.-.48*frame.thunder));
    return mix(air,storm,frame.rain*(.89+.11*frame.rain));
}

override CLOUD_SHADOWS: bool = true;
override CLOUD_STEPS: i32 = 14;

const WEATHER_TILE = 8192.;
const CLOUD_BASE = 448.;
const CLOUD_DEPTH = 123.;
const WIND_FRAME = mat2x2f(.8515,-.5591,.7805,.5368);
const CLOUD_SHEAR = vec2f(.29,.082);

fn cloud_origin() -> vec2f {
    let p = WIND_FRAME*frame.camera_position.xz+vec2f(3674.4,-2779.8);
    let origin = p-16384.*floor(p/16384.);
    return origin-vec2f(frame.time*(16384./3600.),0.);
}

fn cloud_field(uv: vec2f) -> vec4f {
    return textureSampleLevel(rl_sky, rl_sky_sampler, uv, 0.);
}

fn convection() -> f32 {
    return smoothstep(.39,.72,frame.sun_direction.y)*(1.-frame.rain);
}

fn cloud_moisture(p: vec2f, fair: f32) -> f32 {
    if fair<=0. { return 0.; }
    let weather = cloud_field(p/(2.*WEATHER_TILE)).ba-.5;
    return fair*(.075+dot(weather,vec2f(.25,.115)));
}

fn cloud_coverage() -> f32 {
    return frame.rain*(.207+.061*frame.rain)+.068*frame.thunder;
}

// Cumulus is measured from the condensation level up. Wind shears its top
// and a second weather channel perturbs the base of the cloud.
fn cloud_shape(p: vec3f) -> f32 {
    let weather = cloud_field((p.xz-CLOUD_SHEAR*p.y)/WEATHER_TILE);
    let h = (p.y+(weather.a-.5)*31.-4.)/CLOUD_DEPTH;
    let underside = max(0.,1.-h*10.);
    let cap = max(0.,h-.155);
    let boundary = .652+.939*cap*cap+.52*underside*underside-cloud_coverage();
    return weather.b-boundary;
}

fn cloud_visibility(position: vec3f) -> f32 {
    if !CLOUD_SHADOWS || CLOUD_STEPS==0 || frame.dimension!=0 { return 1.; }
    let sun = frame.sun_direction;
    let fair = convection();
    let height = CLOUD_BASE+.24*CLOUD_DEPTH*(1.+.37*fair)-frame.camera_position.y-position.y;
    if sun.y<=.015 || height<=0. { return 1.; }
    let offset = position.xz+sun.xz*(height/max(.072,sun.y));
    let projected = cloud_origin()+WIND_FRAME*offset-CLOUD_SHEAR*(.24*CLOUD_DEPTH);
    let weather = cloud_field(projected/WEATHER_TILE).b+cloud_moisture(projected,fair);
    let shadow = smoothstep(.565,.804,weather+cloud_coverage());
    return 1.-shadow*(.45*smoothstep(.015,.21,sun.y));
}

fn ice_veil(sky_color: vec3f, ray: vec3f, origin: vec2f) -> vec3f {
    if ray.y<=.025 { return sky_color; }
    let sun = frame.sun_direction;
    let p = WIND_FRAME*ray.xz*(1850./(ray.y+.037));
    let uv = (p+origin*2.)/16384.;
    let fibres = cloud_field(uv);
    let knots = cloud_field(uv*.5+.32).b;
    let narrow = cloud_field(uv*vec2f(2.,4.)+fibres.ba*.035).a;
    let tau = smoothstep(.47,.94,fibres.a*.67+knots*.36+narrow*.24)
        *smoothstep(.025,.22,ray.y)*.179;
    let day = smoothstep(-.16,.16,sun.y);
    let hue = mix(vec3f(1.42,.784,.423),vec3f(1.01,1.02,1.06),smoothstep(.297,.646,sun.y))
        *(.022+day*(.72+.63/(1.+8.*(1.-dot(ray,sun)))));
    let stratus = .772+.284*fibres.b+.181*narrow;
    let rain = frame.rain*frame.rain*smoothstep(.025,.16,ray.y);
    return mix(sky_color,hue,tau*(1.-frame.rain))*mix(1.,stratus,rain);
}

struct CloudLayer {
    start: f32,
    finish: f32,
    depth: f32,
    fair: f32,
    base: vec3f,
    view: vec3f,
    light: vec3f,
    ambient: vec3f,
    direct: vec3f,
    haze: f32,
    fade: f32,
    moisture: f32,
}

fn cloud_direction(ray: vec3f, growth: f32) -> vec3f {
    let xz = WIND_FRAME*ray.xz;
    return vec3f(xz.x,ray.y/growth,xz.y);
}

// Both the full march and projected weather use the same layer bounds,
// transported view and light directions, moisture and scattering lobes.
fn cloud_layer(ray: vec3f, origin: vec2f) -> CloudLayer {
    let sun = frame.sun_direction;
    let fair = convection();
    let growth = 1.+.37*fair;
    let depth = CLOUD_DEPTH*growth;
    let height = frame.camera_position.y-CLOUD_BASE;
    let slope = select(ray.y,.0001,abs(ray.y)<.0001);
    let entry = -height/slope;
    let exit_point = (depth-height)/slope;
    let start = max(min(entry,exit_point),0.);
    let finish = min(max(entry,exit_point),7600.);
    var layer: CloudLayer;
    if finish<=start { return layer; }
    layer.start = start;
    layer.finish = finish;
    layer.depth = depth;
    layer.fair = fair;
    layer.base = vec3f(origin.x,height/growth,origin.y);
    layer.view = cloud_direction(ray,growth);
    let light = select(sun,-sun,sun.y<-.10);
    let phase = max(0.,1.-dot(ray,light));
    layer.light = cloud_direction(light,growth);
    let day = smoothstep(-.19,.13,sun.y);
    let noon = smoothstep(.299,.637,sun.y);
    var ambient = mix(vec3f(.164,.121,.106),vec3f(.251,.319,.423),noon);
    ambient = mix(vec3f(.009,.013,.025)*NIGHT_LIGHT,ambient,day);
    let overcast = frame.rain*frame.rain;
    let storm = 1.-.48*frame.thunder;
    let rain_ambient = mix(vec3f(.006,.009,.014),vec3f(.13,.155,.196),day);
    layer.ambient = mix(ambient,rain_ambient*storm,overcast);
    var direct = mix(vec3f(2.06,1.173,.639),vec3f(1.45,1.346,1.239),noon);
    direct *= mix(vec3f(1.,.51,.28),vec3f(1.),smoothstep(-.067,.171,sun.y));
    direct *= smoothstep(-.098,.15,sun.y)*(1.-.92*frame.rain);
    let lunar = smoothstep(.102,.218,-sun.y)*(.56+.44*cos(f32(frame.moon_phase)*.785398));
    direct += vec3f(.026,.043,.078)*NIGHT_LIGHT*lunar*(1.-frame.rain);
    direct *= .75+.66/(1.+7.*phase)+1.84/(1.+94.*phase);
    layer.direct = mix(direct,vec3f(.106,.122,.143)*day*storm,overcast);
    layer.haze = exp2(-mix(.000143,.00047,fair)*max(start-310.,0.));
    layer.fade = 1.-smoothstep(mix(5250.,3200.,fair),7550.,start);
    let centre = layer.base+layer.view*mix(start,finish,.24);
    layer.moisture = cloud_moisture(centre.xz,fair);
    return layer;
}

fn dimension_sky(ray: vec3f) -> vec3f {
    if frame.dimension==-1 {
        return max(frame.fog_color,vec3f(.036,.006,.003))*(.82-.24*ray.y);
    }
    let chart = ray.xz/(1.+abs(ray.y));
    let knot = cloud_field(chart*.79+vec2f(.21,.33));
    let veil = cloud_field(chart*1.52+.17*knot.ba).a;
    let belt = dot(ray,vec3f(.71,.63,-.31))+.26*(knot.b-.5);
    let dust = exp2(-23.*belt*belt)*(.13+veil*veil);
    let tint = mix(vec3f(.037,.012,.055),vec3f(.011,.046,.074),knot.b);
    return vec3f(.0039,.0024,.0098)+dust*tint;
}

// Riverlight's msSky(ray, false), without the disc or the volumetric march.
// Distant terrain may already have evaluated the clear radiance for this ray.
fn reflected_weather(ray: vec3f, air: vec3f) -> vec3f {
    if CLOUD_STEPS==0 { return air; }
    let origin = cloud_origin();
    let background = ice_veil(air,ray,origin);
    let layer = cloud_layer(ray,origin);
    if layer.fade<=0. { return background; }
    let point = layer.base+layer.view*mix(layer.start,layer.finish,.27);
    let mass = cloud_shape(point)+layer.moisture;
    let alpha = smoothstep(-.045,.135,mass);
    if alpha<=0. { return background; }
    let occlusion = cloud_field((point.xz+layer.light.xz*61.)/WEATHER_TILE).b+layer.moisture;
    let scattered = mix(mix(.71,.52,layer.fair),.095,smoothstep(.49,.81,occlusion));
    let cloud = layer.ambient+layer.direct*scattered;
    return mix(background,cloud,alpha*layer.haze*layer.fade);
}

fn reflected_sky(ray: vec3f) -> vec3f {
    if frame.dimension==-1 || frame.dimension==1 { return dimension_sky(ray); }
    return reflected_weather(ray,atmosphere(ray));
}
