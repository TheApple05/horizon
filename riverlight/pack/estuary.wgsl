// Angais, Riverlight 1.0, lib/estuary.glsl. The atlas stores each soil's
// height beside its colour and a hand-built strip for the smaller mips.
struct Soil {
    color: vec3f,
    height: f32,
    slope: vec3f,
    ao: f32,
    gloss: f32,
}

fn blend_soil(a: Soil, b: Soil, blend: f32) -> Soil {
    let t=saturate(blend+blend*(1.-blend)*(b.height-a.height)*1.56);
    return Soil(mix(a.color,b.color,t),mix(a.height,b.height,t),
        mix(a.slope,b.slope,t),mix(a.ao,b.ao,t),mix(a.gloss,b.gloss,t));
}

struct BankSample {
    normal: vec3f,
    substrate: f32,
    deposits: vec2f,
    cliff: f32,
}

fn ground_sample(p: vec3f, default_soil: f32) -> BankSample {
    let corner=vec3f(bitcast<f32>(ground_grid[0]),bitcast<f32>(ground_grid[1]),bitcast<f32>(ground_grid[2]));
    let cell=p-corner;
    let rim=min(cell,vec3f(190.,94.,190.)-cell);
    let fade=smoothstep(0.,3.,min(min(rim.x,rim.z),rim.y));
    if fade<=0. { return BankSample(vec3f(0.),default_soil,vec2f(0.),0.); }
    let q=vec3u(cell);
    let index=3u+q.x+192u*(q.z+192u*q.y);
    let f=fract(cell);
    const seams=array<f32,5>(0.,86./255.,146./255.,182./255.,1.);
    var axis=vec3f(0.);
    var values=vec4f(0.);
    for(var i=0u;i<8u;i++) {
        let step=vec3u(i&1u,i>>2u,(i>>1u)&1u);
        let w=select(1.-f,f,step!=vec3u(0));
        let weight=w.x*w.y*w.z;
        let v=ground_grid[index+step.x+192u*(step.z+192u*step.y)];
        let g=vec3f(vec3u(v,v>>4u,v>>8u)&vec3u(15))-4.;
        axis+=g*(weight*inverseSqrt(max(.001,dot(g,g))));
        let wet=(v>>12u)&3u;
        let water=select(select(0.,158./255.,wet==1u),1.,wet==2u);
        let seam=seams[min(4u,(v>>20u)&7u)];
        values+=weight*vec4f(f32((v>>14u)&63u)/32.,seam,water,f32(v>>23u)/255.);
    }
    return BankSample(axis*fade,mix(default_soil,values.x,fade),values.yz*fade,values.w*fade);
}

fn bed_height(origin: vec2f, q: vec2f, level: f32) -> f32 {
    return textureSampleLevel(rl_strata,rl_strata_sampler,tile_uv(origin,q,level),0.).a;
}

fn bed_hit(origin: vec2f, q: vec2f, level: f32, travel: vec2f) -> f32 {
    // In the River preset there are only three intervals. The signs at
    // their two common endpoints determine the first contact interval.
    if RELIEF_STEPS==6 {
        let a=2./3.-bed_height(origin,q+travel/3.,level);
        let b=1./3.-bed_height(origin,q+travel*(2./3.),level);
        var lo=a;
        var hi=b;
        var end=2.;
        if a<=0. {
            lo=1.-bed_height(origin,q,level); hi=a; end=1.;
        } else if b>0. {
            lo=b; hi=-bed_height(origin,q+travel,level); end=3.;
        }
        return (end-1.+saturate(lo/max(.00001,lo-hi)))/3.;
    }
    var last=1.-bed_height(origin,q,level);
    let steps=clamp(RELIEF_STEPS/2,3,10);
    for(var i=1;i<=steps;i++) {
        let t=f32(i)/f32(steps);
        let excess=1.-t-bed_height(origin,q+travel*t,level);
        if excess<=0. {
            return (f32(i-1)+saturate(last/max(.00001,last-excess)))/f32(steps);
        }
        last=excess;
    }
    return 1.;
}

fn sediment(i: u32, p: vec3f, u: vec3f, v: vec3f, normal: vec3f, ray: vec3f, pixel: f32, relief: f32) -> Soil {
    const dims=array<vec2f,12>(vec2f(1.55,.014),vec2f(1.12,.011),vec2f(1.08,.026),
        vec2f(.58,.013),vec2f(1.38,.009),vec2f(1.49,.018),vec2f(1.64,.013),vec2f(1.83,.043),
        vec2f(1.23,.022),vec2f(3.25,.100),vec2f(1.40,.046),vec2f(1.20,.020));
    let dim=dims[i];
    let org=vec2f(1184.*f32(i%3u),816.*f32(i/3u));
    var q=vec2f(dot(p,u),dot(p,v))/dim.x;
    let lod=clamp(log2(pixel*768./dim.x)-.55,0.,6.);
    let m=floor(lod);
    if RELIEF_STEPS>0 && relief>.001 && lod<3. {
        let along=ray/max(.22,-dot(normal,ray))+normal;
        let travel=vec2f(dot(along,u),dot(along,v))*(relief*dim.y/dim.x)*(1.-smoothstep(1.4,3.,lod));
        q+=travel*bed_hit(org,q,m,travel);
    }
    let uv=tile_uv(org,q,m);
    var paint=textureSampleLevel(rl_strata,rl_strata_sampler,uv,0.);
    var micro=textureSampleLevel(rl_strata_n,rl_strata_n_sampler,uv,0.);
    if lod>0. && m<6. {
        let other=tile_uv(org,q,m+1.);
        paint=mix(paint,textureSampleLevel(rl_strata,rl_strata_sampler,other,0.),fract(lod));
        micro=mix(micro,textureSampleLevel(rl_strata_n,rl_strata_n_sampler,other,0.),fract(lod));
    }
    let sn=micro.xy*2.-1.;
    let grad=(sn.x*u+sn.y*v)*inverseSqrt(max(.18,1.-dot(sn,sn)));
    return Soil(paint.rgb,paint.a,grad,micro.b,micro.a);
}

fn riverbed(input: MaterialInput, base: vec3f, face: vec3f, cover: f32, substrate: f32, current: Rock) -> Rock {
    let d=length(input.position);
    if cover<.001 || d>=74. { return current; }
    var p=input.position+frame.camera_position;
    let ray=normalize(input.position);
    let h=p.xz+vec2f(.276,-.571)*p.y;
    let curve=textureSampleLevel(rl_sky,rl_sky_sampler,h/83.,0.);
    let forms=textureSampleLevel(rl_sky,rl_sky_sampler,(h+curve.ba*1.35)/31.,0.);
    let decay=textureSampleLevel(rl_sky,rl_sky_sampler,(h+forms.ba*.23)/7.6,0.);
    let warp=.25*(curve.ba-.5)+.086*(forms.ba-.5);
    p+=vec3f(warp.x,.033*(forms.a-.5),warp.y);
    let grade=max(0.,base.y);
    let drift=(curve.b-.5)*.81+(forms.a-.5)*.61+(decay.a-.5)*.31;
    let resting=smoothstep(.49,.86,grade+drift*.31);
    let sand=smoothstep(-.074,.12,drift+.13*(grade-.84));
    let grit=1.-smoothstep(.085,.47,abs(drift)*1.85+abs(grade-.76));
    let w=chart_area(base,face);
    let facing=max(.075,abs(dot(ray,base)));
    let pixel=max(.00001,2.*d/(frame.resolution.y*abs(frame.projection[1].y)*sqrt(facing)));
    let relief=(1.-smoothstep(3.,10.,d))*smoothstep(.11,.40,facing)*RELIEF_SCALE;
    let u=vec3f(.96,0.,.28);
    let v=vec3f(.28,0.,-.96);
    var soil=Soil(vec3f(.31,.28,.21),.5,vec3f(0.),1.,.22);
    if w.y>.001 {
        if sand<.999 { soil=sediment(7u,p,u,v,base,ray,pixel,relief); }
        if sand>.001 {
            let fine=sediment(6u,p,vec3f(.8,0.,-.6),vec3f(-.6,0.,-.8),base,ray,pixel,relief*.56);
            soil=blend_soil(soil,fine,sand);
        }
        let silt=grit*(1.-smoothstep(8.,22.,d))*.82;
        if silt>.01 { soil=blend_soil(soil,sediment(3u,p,u,v,base,ray,pixel,relief*.51),silt); }
        if resting<.997 { soil=blend_soil(sediment(8u,p,u,v,base,ray,pixel,relief*.55),soil,.26+.74*resting); }
    }
    if w.y<.999 {
        let down=vec3f(0.,-1.,0.);
        let lag=smoothstep(.35,.76,grade+drift*.50)*(.54-.22*sand);
        var wall=soil;
        if w.x>.0002 {
            let along=vec3f(0.,0.,1.);
            wall=sediment(8u,p,along,down,base,ray,pixel,relief*.67);
            if lag>.005 {
                let slope=vec3f(.616*sign(base.x),-.788,0.);
                wall=blend_soil(wall,sediment(7u,p,along,slope,base,ray,pixel,relief*.72),lag);
            }
        }
        if w.z>.0002 {
            let across=vec3f(1.,0.,0.);
            var other=sediment(8u,p,across,down,base,ray,pixel,relief*.67);
            if lag>.005 {
                let slope=vec3f(0.,-.788,.616*sign(base.z));
                other=blend_soil(other,sediment(7u,p,across,slope,base,ray,pixel,relief*.72),lag);
            }
            wall=blend_soil(wall,other,w.z/max(.0001,w.x+w.z));
        }
        soil=blend_soil(wall,soil,w.y);
    }
    let strength=cover*mix(.24+.54*resting,1.,smoothstep(.02,.76,substrate+drift*.19))*(1.-smoothstep(38.,74.,d));
    let patina=(1.-sand)*smoothstep(.425,.73,forms.b+.27*(decay.a-.5));
    let dust=soil.color*(.975+.22*(curve.a-.5)+.14*(forms.b-.5))*mix(vec3f(1.),vec3f(.77,.956,.65),patina*.86);
    let slope=soil.slope-base*dot(soil.slope,base);
    let mapped=normalize(base+slope*(.69+.14*resting));
    let normal=normalize(mix(current.normal,select(base,mapped,USE_NORMALS),strength));
    return Rock(mix(current.color,dust,strength),normal,
        mix(current.ao,clamp(pow(input.ao,1./2.2),.14,1.)*soil.ao,strength),mix(current.gloss,soil.gloss+.08,strength));
}
