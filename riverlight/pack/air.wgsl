// Reassemble the upper and lower bytes of the integrated atmosphere tables.
// Sun-facing angle occupies the slice axis. Height is sqrt distributed.
fn sky_slice(uv: vec2f) -> vec3f {
    let hi = textureSampleLevel(rl_sky_scattering, rl_sky_scattering_sampler, uv, 0.).rgb;
    let lo = textureSampleLevel(rl_sky_scattering, rl_sky_scattering_sampler, uv + vec2f(.5,0.), 0.).rgb;
    return (256.*hi + lo) / 257.;
}

fn atmosphere(ray: vec3f) -> vec3f {
    let sun = frame.sun_direction;
    let h = sun.y * mix(.228,1.,smoothstep(.33,.82,sun.y));
    let angle = max(0., 1.-dot(ray,sun));
    let y = saturate((sign(h)*sqrt(abs(h))+.46)/1.46);
    let z = sqrt(min(1.,angle*.5))*27.;
    let plane = min(26.,floor(z));
    let uv = (vec2f(sqrt(max(0.,ray.y))*103., plane*80.+y*79.)+.5) / vec2f(208.,2240.);
    let encoded = mix(sky_slice(uv),sky_slice(uv+vec2f(0.,1./28.)),z-plane);
    let day = smoothstep(-.19,.145,sun.y);
    let noon = smoothstep(.298,.662,sun.y);
    let horizon = exp2(-9.46*max(0.,ray.y));
    let incident = mix(vec3f(40.,32.7,27.1),vec3f(19.2,18.6,16.9),noon);
    let zenith = mix(vec3f(.069,.176,.354),vec3f(.072,.229,.531),noon);
    let haze = mix(vec3f(.894,.586,.307),vec3f(.867,1.039,1.198),noon);
    let base = mix(zenith,haze,horizon)*day + direct_light()*(.15/(1.+8.3*angle)+.7/(1.+40.*angle));
    let integrated = 2.*encoded*encoded*incident;
    let f = smoothstep(-.21,.29,sun.y)*mix(.738,.966,noon)*(1.-.92*horizon);
    let night = mix(vec3f(.0023,.0043,.0116),vec3f(.018,.025,.039),horizon);
    let clear = mix(base,integrated,f) + night * ((1.-day)*NIGHT_LIGHT);
    return mix(clear,sky_light()*(1.25+1.4*horizon),frame.rain);
}

fn weather_uv(position: vec2f) -> vec2f {
    let wind = mat2x2f(.8515,-.5591,.7805,.5368);
    return (wind * (position + frame.camera_position.xz) + vec2f(3674.4-frame.time*(16384./3600.),-2779.8))/8192.;
}

fn cloud_field(uv: vec2f) -> vec4f {
    return textureSampleLevel(rl_sky, rl_sky_sampler, uv, 0.);
}

// Weather cells move in the same coordinates as the cloud volume.
override CLOUD_SHADOWS: bool = true;
override CLOUD_STEPS: i32 = 14;

fn cloud_visibility(position: vec3f) -> f32 {
    if !CLOUD_SHADOWS || CLOUD_STEPS==0 || frame.dimension!=0 { return 1.; }
    let sun = frame.sun_direction;
    let fair = smoothstep(.39,.72,sun.y)*(1.-frame.rain);
    let height = 448.+.24*123.*(1.+.37*fair)-frame.camera_position.y-position.y;
    if sun.y<=.015 || height<=0. { return 1.; }
    let uv = weather_uv(position.xz+sun.xz*(height/max(.072,sun.y)))-vec2f(.29,.082)*(.24*123./8192.);
    let moisture = fair*(.075+dot(cloud_field(.5*uv).ba-.5,vec2f(.25,.115)));
    let cover = frame.rain*(.207+.061*frame.rain)+.068*frame.thunder;
    let shadow = smoothstep(.565,.804,cloud_field(uv).b+moisture+cover);
    return 1.-shadow*(.45*smoothstep(.015,.21,sun.y));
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
