// Riverlight's mirror contains the unfogged terrain and negative reciprocal
// clip w. Zero is sky. Rebuild the hit in the mirrored camera, then undo
// the same plane reflection as Horizon's view::mirror_view_projection.
fn mirror_position(uv: vec2f, reciprocal_w: f32) -> vec3f {
    let ndc = uv*vec2f(2.,-2.)+vec2f(-1.,1.)-frame.jitter;
    let inv = frame.projection_inverse;
    let base = inv*vec4f(ndc,0.,1.);
    let depth = (reciprocal_w-base.w)/inv[2].w;
    let view = (base.xyz+inv[2].xyz*depth)/reciprocal_w;
    let point = (frame.view_inverse*vec4f(view,0.)).xyz;
    let plane = frame.water_plane-frame.camera_position.y;
    return vec3f(point.x,2.*plane-point.y,point.z);
}

// Angais' lib/water_shadow.glsl uses a second view only after tracing the
// eye's depth. Keep that same visibility test with the mirror as second view.
fn mirror_return(start: vec3f, ray: vec3f, seed_uv: vec2f, sky: f32) -> vec4f {
    let seed = textureSampleLevel(reflection,reflection_sampler,seed_uv,0.);
    // Compatible with earlier renderers which provide ordinary coverage.
    if seed.a>=0. { return seed; }
    let reach = min(frame.far,frame.fog_render.y);
    if dot(start.xz,start.xz)>=reach*reach { return vec4f(0.); }

    // The actual wave ray departs from the flat mirror at the water, not
    // at the camera. Reproject once at the first estimate of the bank depth.
    let projection = frame.projection*frame.view;
    let plane = frame.water_plane-frame.camera_position.y;
    let p = projection*vec4f(start.x,2.*plane-start.y,start.z,1.);
    let q = projection*vec4f(ray.x,-ray.y,ray.z,0.);
    var uv = seed_uv;
    if abs(q.w)>.02 {
        let distance_m = (-1./seed.a-p.w)/q.w;
        if distance_m>0. {
            uv = water_uv(p+q*min(distance_m,reach));
            if edge_distance(uv)<=0. { return vec4f(0.); }
        }
    }

    // At a silhouette the four texels can have different depths, or no
    // bank at all. Test each independently before combining their radiance.
    let size = vec2i(textureDimensions(reflection));
    let coord = uv*vec2f(size)-.5;
    let base = vec2i(floor(coord));
    let f = fract(coord);
    var sum = vec4f(0.);
    for(var i=0;i<4;i++) {
        let corner = vec2i(i&1,i>>1);
        let pixel = clamp(base+corner,vec2i(0),size-1);
        let sample_light = textureLoad(reflection,pixel,0);
        if sample_light.a>=0. { continue; }
        let centre = (vec2f(pixel)+.5)/vec2f(size);
        let point = mirror_position(centre,-sample_light.a);
        let delta = point-start;
        let d = dot(delta,ray);
        if d<=0. { continue; }
        let footprint = 2./(-sample_light.a*abs(frame.projection[1].y)*f32(size.y));
        let width = .16+min(.72,1.4*footprint);
        let error = length(delta-ray*d);
        let fade = 1.-smoothstep(.88*reach,reach,length(point.xz));
        let basis = select(1.-f,f,corner!=vec2i(0));
        let w = basis.x*basis.y*fade*(1.-smoothstep(.35*width,width,error));
        if w<=0. { continue; }

        var color = sample_light.rgb;
        let clip = projection*vec4f(point,1.);
        let screen = water_uv(clip);
        if clip.w>0. && edge_distance(screen)>0. {
            let depth = water_depth(screen);
            let diff = water_z(depth)-clip.w;
            let span = width+.012*clip.w;
            if depth<=0. || diff>2.*span { continue; }
            if abs(diff)<span {
                color = mix(color,water_scene(screen),1.-smoothstep(.3*span,span,abs(diff)));
            }
        }
        if frame.dimension==0 { color = aerial(color,start,ray,d,0.,sky,false); }
        sum += w*vec4f(color,1.);
    }
    return vec4f(sum.rgb/max(1.e-8,sum.a),min(1.,sum.a));
}
