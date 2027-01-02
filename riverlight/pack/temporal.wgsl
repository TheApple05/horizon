// Riverlight temporal resolve. Store unjittered scene-linear HDR radiance
// and positive view depth. A rotating sky has no translation or parallax.
override TEMPORAL_AA: bool = true;

fn temporal_space(c: vec3f) -> vec3f {
    let y = dot(c,vec3f(.25,.5,.25));
    return vec3f(y,.5*(c.r-c.b),c.g-y)/(1.+.06*y);
}

fn temporal_rgb(v: vec3f) -> vec3f {
    let c = vec3f(v.x+v.y-v.z,v.x+v.z,v.x-v.y-v.z);
    return max(vec3f(0.),c/max(.001,1.-.06*v.x));
}

// Three filter taps per axis. The positive centre pair is combined in
// one hardware linear sample, the outer lobes retain their negative sign.
fn cubic_axis(f: f32) -> vec4f {
    let e = -.66*f*(1.-f);
    let left = e*(1.-f);
    let right = e*f;
    return vec4f(left,1.-e,right,(f+left-2.*right)/(1.-e));
}

fn history_cubic(pos: vec2f) -> vec3f {
    let anchor = floor(pos-.5)+.5;
    let f = pos-anchor;
    let wx = cubic_axis(f.x);
    let wy = cubic_axis(f.y);
    let u = (anchor.x+vec3f(-1.,wx.w,2.))/frame.resolution.x;
    let v = (anchor.y+vec3f(-1.,wy.w,2.))/frame.resolution.y;
    var result = vec3f(0.);
    for(var j=0; j<3; j++) {
        var row = textureSampleLevel(river_history_previous,linear_sampler,vec2f(u.x,v[j]),0.).rgb*wx.x;
        row += textureSampleLevel(river_history_previous,linear_sampler,vec2f(u.y,v[j]),0.).rgb*wx.y;
        row += textureSampleLevel(river_history_previous,linear_sampler,vec2f(u.z,v[j]),0.).rgb*wx.z;
        result += row*wy[j];
    }
    return max(vec3f(0.),result);
}

fn recentre(j: f32, lobe: f32) -> vec3f {
    let t = abs(j);
    let outer = -lobe*t*(1.-t);
    return vec3f(outer+max(-j,0.),1.-t-2.*outer,outer+max(j,0.));
}

fn post(input: PostInput) -> vec4f {
    let sky = input.depth<=0.;
    let ndc = input.uv*vec2f(2.,-2.)+vec2f(-1.,1.);
    // Reconstruct at the display centre. Both matrices omit jitter and
    // the previous resolve already removed it from the stored history.
    let view = frame.projection_inverse*vec4f(ndc,input.depth,1.);
    let distance_m = min(64000.,1./max(1.e-7,view.w));
    let now = vec4f(input.color.rgb,select(distance_m,64000.,sky));
    if !TEMPORAL_AA || frame.frame_index<2u || frame.delta_time<=0. { return now; }
    let p = (frame.view_inverse*vec4f(view.xyz*distance_m,0.)).xyz;
    let old_p = select(vec4f(p+frame.camera_motion,1.),vec4f(p,0.),sky);
    let clip = frame.previous_view_projection*old_p;
    if !(clip.w>0.) { return now; }
    let dims = frame.resolution;
    let pos = (clip.xy/clip.w*vec2f(.5,-.5)+.5)*dims;
    if any(pos<vec2f(0.)) || any(pos>=dims) { return now; }
    let speed = length(pos-input.uv*dims);
    let nearest = textureLoad(river_history_previous,vec2i(pos),0);
    if !(nearest.a>0. && nearest.a<=65504.) { return now; }
    var history = nearest.rgb;
    if speed>.004 {
        let inset = min(pos,dims-pos);
        if min(inset.x,inset.y)<2. {
            history = textureSampleLevel(river_history_previous,linear_sampler,pos/dims,0.).rgb;
        } else {
            history = history_cubic(pos);
        }
    }
    if !all(abs(history)<=vec3f(65504.)) { return now; }
    let old = temporal_space(history);
    let pixel = vec2i(input.uv*dims);
    let front = translucent_surface_at(pixel);
    let fluid = front.present && abs(front.data-.5)<.01;
    let surface = surface_at(pixel);
    let plant = surface.present && surface.data>.99 && !fluid;
    let jitter = frame.jitter*vec2f(.5,-.5)*dims;
    let lobe = select(.25,.125,fluid);
    let wx = recentre(jitter.x,lobe);
    let wy = recentre(jitter.y,lobe);
    var lo = vec3f(34.);
    var hi = vec3f(-34.);
    var sum = vec3f(0.);
    var squares = vec3f(0.);
    var current = vec3f(0.);
    var slope = vec2f(0.);
    for(var y=-1; y<=1; y++) {
        for(var x=-1; x<=1; x++) {
            let q = clamp(pixel+vec2i(x,y),vec2i(0),vec2i(dims)-1);
            var sample_color = input.color.rgb;
            if x!=0 || y!=0 { sample_color = textureLoad(previous,q,0).rgb; }
            let c = temporal_space(sample_color);
            current += c*(wx[x+1]*wy[y+1]);
            sum += c;
            squares += c*c;
            slope += vec2f(f32(x),f32(y))*c.x;
            lo = min(lo,c);
            hi = max(hi,c);
        }
    }
    current = clamp(current,lo,hi);
    let span = hi.x-lo.x+.025*current.x+.001;
    let mean = sum/9.;
    let sigma = sqrt(max(vec3f(0.),squares/9.-mean*mean));
    let motion = smoothstep(.20,2.75,speed);
    let mismatch = abs(nearest.a-clip.w)/max(.012,.013*clip.w);
    var occlusion = smoothstep(.65,2.8,mismatch);
    if sky { occlusion = 1.-smoothstep(.62,.85,nearest.a/clip.w); }
    let dynamic = select(select(select(0.,.34,plant),.45,frame.eye_in!=0u),1.,fluid);
    let gamma = 1.77-.28*motion-.31*dynamic-.29*occlusion;
    let slack = .00033+.018*max(0.,current.x);
    lo = max(lo,mean-gamma*sigma)-slack;
    hi = min(hi,mean+gamma*sigma)+slack;
    let center = .5*(hi+lo);
    let dist = abs(old-center)/max(.5*(hi-lo),vec3f(.00015));
    let violation = max(dist.x,max(dist.y,dist.z));
    let clipped = center+(old-center)/max(1.,violation);

    let innovation = abs(old.x-current.x)/(sigma.x+.06*mean.x+.002);
    let reactive = smoothstep(.48,1.95,innovation);
    let slow = smoothstep(.017,.044,frame.delta_time);
    var weight = .895-.11*motion-.045*smoothstep(7.,40.,speed);
    let fraction = fract(pos-.5);
    let softness = 4.*fraction*(1.-fraction);
    weight -= .25*max(softness.x,softness.y)*(1.-.65*dynamic);
    weight = max(.20,weight-dynamic*(.300+.300*reactive+.067*slow));
    weight *= 1.-occlusion*(.08+.71*motion)*(.39+.61*reactive);
    weight *= 1.-.52*smoothstep(1.22,3.8,violation);
    weight *= 1.-smoothstep(4.,12.,innovation);

    let direction = smoothstep(.92,5.42,dot(slope,slope)/(span*span));
    let score = (mean.x-old.x)*(current.x-old.x)/(span*span);
    let departure = max(direction*smoothstep(.082,.31,score),smoothstep(.49,.86,score));
    if !fluid { weight *= 1.-.94*departure*select(occlusion,1.,plant || sky); }
    return vec4f(temporal_rgb(mix(current,clipped,saturate(weight))),now.a);
}
