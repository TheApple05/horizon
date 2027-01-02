// Angais, Riverlight 1.0 lib/shadows.glsl. The projection and the centre
// texel scale come from Horizon, including its current shadow cache pose.
override SHADOW_SAMPLES: i32 = 10;
override SUN_RADIUS: f32 = 1.;

fn visibility(position: vec3f, face: vec3f, sky_value: f32, soft: bool, water_pass: bool) -> f32 {
    if frame.dimension!=0 { return 1.; }
    if frame.rain>=.9999 { return 0.; }
    let fallback = smoothstep(.77,.99,sky_value);
    if frame.shadow_distance<=0. || frame.has_shadow==0u { return fallback; }
    let fade = smoothstep(.78,.98,length(position.xz)/frame.shadow_distance);
    if fade>.999 { return fallback; }
    let light = frame.light_direction;
    let nl = dot(face,light);
    let slope = sqrt(max(0.,1.-nl*nl));
    let clip = frame.shadow_view_proj*vec4f(position,1.);
    let k = frame.shadow_distortion;
    let warp = max(.0001,1.-k+k*length(clip.xy));
    let footprint = 2.*frame.shadow_distance*warp/frame.shadow_resolution;
    let bias = face*(sign(nl)*(.004+footprint*select(1.04,.52,soft)*slope))
        +light*(.003+.19*footprint);
    let coord = shadow_position(position+bias);
    if any(abs(coord-.5)>vec3f(.498)) { return fallback; }
    let pixel = coord.xy*frame.shadow_resolution;
    let seed = fract(52.982*fract(dot(floor(pixel),vec2f(.06711056,.00583715)))+.375*f32(frame.frame_index&7u));
    let spin = vec2f(cos(seed*6.2831853),sin(seed*6.2831853));
    let vogel = mat2x2f(-.737368878,.675490294,-.675490294,-.737368878);
    let minimum = select(1.03,1.48,soft)+.26*smoothstep(.1,.7,slope);
    var radii = vec2f(minimum);
    var radial = vec2f(0.);
    if !water_pass && SHADOW_SAMPLES>=10 && SUN_RADIUS>0. && footprint<.12 {
        radial = clip.xy*vec2f(1.,-1.)*inverseSqrt(max(dot(clip.xy,clip.xy),1e-8));
        let scale = (1.-k)/warp;
        let dz = max(1.e-7,abs((frame.shadow_view_proj*vec4f(light,0.)).z));
        let projected = .004652*SUN_RADIUS/max(.001,footprint);
        let span = clamp(12.*projected,1.30,6.);
        let probes = select(5,9,SHADOW_SAMPLES>=16);
        var probe = spin;
        var total = 0.;
        var weight = 0.;
        for(var i=0;i<9;i++) {
            if i>=probes { break; }
            let t = f32(i)/f32(probes-1);
            let offset = (probe+(scale-1.)*dot(radial,probe)*radial)*(t*span);
            let tap = vec2i(clamp(pixel+offset,vec2f(0.),vec2f(frame.shadow_resolution-1.)));
            let reach = (coord.z-textureLoad(shadow_map,tap,0))/dz;
            let threshold = .055+footprint*(1.+t*span)*slope/max(.12,abs(nl));
            let w = smoothstep(threshold,threshold+.22,reach)*(1.-.45*t);
            total += w*clamp(reach,0.,26.);
            weight += w;
            probe = vogel*probe;
        }
        let angular = min(6.7,projected*total/max(1.,weight));
        let r = vec2f(scale,1.)*angular;
        radii = sqrt(r*r+minimum*minimum);
    }
    let count = select(SHADOW_SAMPLES,4,water_pass);
    var sum = 0.;
    var axis = spin/frame.shadow_resolution;
    for(var i=0;i<24;i++) {
        if i>=count { break; }
        let xy = radii.y*axis+(radii.x-radii.y)*dot(radial,axis)*radial;
        let offset = xy*sqrt((f32(i)+.5)/f32(count));
        sum += textureSampleCompareLevel(shadow_map,shadow_sampler,coord.xy+offset,coord.z);
        axis = vogel*axis;
    }
    return mix(sum/f32(count),fallback,fade);
}
