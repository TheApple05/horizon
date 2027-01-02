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
