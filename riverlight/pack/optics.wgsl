// Riverlight 1.0, lib/optics.glsl. Lengths in metres, radiance in linear RGB.
// Direct irradiance is divided by pi, matching the Lambertian land pass.
const IOR = 1.333;
const AIR_WATER = 1. / IOR;
const PHASE_G = .79;
const SKY_TRANSMISSION = .933594;
const DIFFUSE_SECANT = 1.193033;
const PI_WATER = 3.14159265359;

fn fresnel(mu: f32, eta: f32) -> f32 {
    let cos2 = 1.-eta*eta*(1.-mu*mu);
    if cos2 <= 0. { return 1.; }
    let mt = sqrt(cos2);
    let s = (eta*mu-mt)/max(.000001,eta*mu+mt);
    let p = (mu-eta*mt)/max(.000001,mu+eta*mt);
    return .5*(s*s+p*p);
}

fn refracted_light() -> vec3f {
    let l = frame.light_direction;
    return vec3f(l.x*AIR_WATER,sqrt(1.-AIR_WATER*AIR_WATER*(1.-l.y*l.y)),l.z*AIR_WATER);
}

fn mask_term(mu: f32, a2: f32) -> f32 {
    let a = mu*inverseSqrt(max(1.e-14,a2*(1.-mu*mu)));
    if a>=1.6 { return 0.; }
    return max(0., (1.-1.259*a+.396*a*a)/max(1.e-7,3.535*a+2.181*a*a));
}

fn glitter(v: vec3f, n: vec3f, variance: f32, shadow: f32, radius: f32) -> vec3f {
    let l = frame.light_direction;
    let nl = dot(n,l);
    let nv = dot(n,v);
    if nl<=0. || nv<=0. || shadow<=.0001 { return vec3f(0.); }
    let h = normalize(l+v);
    let nh = dot(n,h);
    if nh<.75 { return vec3f(0.); }
    let vh = clamp(dot(v,h),.001,1.);
    let color = direct_light()*(shadow*fresnel(vh,AIR_WATER));
    let r2 = max(1.e-12,radius*radius);
    if variance<1.e-10 {
        let delta = reflect(-v,n)-l;
        let disc = 1.-smoothstep(.90,1.10,dot(delta,delta)/r2);
        return min(vec3f(4096.),color*disc/r2);
    }
    // The solar disc spreads the half vector differently in each axis.
    let a2 = 2.*(variance+(r2/16.)*vec2f(1.,1./(vh*vh)));
    let slope = (h-n*nh)/nh;
    let tangent = l-v-n*(nl-nv);
    let axis = tangent*inverseSqrt(max(1.e-14,dot(tangent,tangent)));
    let p = dot(slope,axis);
    let sq = vec2f(p*p,max(0.,dot(slope,slope)-p*p));
    let exponent = dot(sq,1./a2);
    if exponent>22. { return vec3f(0.); }
    let d = exp(-exponent)*inverseSqrt(a2.x*a2.y)/(nh*nh*nh*nh);
    let g = 1./(1.+mask_term(nl,2.*variance)+mask_term(nv,2.*variance));
    return min(vec3f(4096.),color*(d*g/(4.*max(.000001,nv))));
}

struct Medium {
    extinction: vec3f,
    scatter: vec3f,
    sky: vec3f,
    beam: vec3f,
    local: vec3f,
    down: vec3f,
    beam_fraction: vec3f,
}

fn water_medium(tint: vec3f, sky: f32, torch: f32, sun: f32) -> Medium {
    let tropic = smoothstep(.50,.82,tint.g)*smoothstep(.50,.80,tint.b);
    let peat = (1.-smoothstep(-.05,.11,tint.b-tint.g))*(1.-smoothstep(.52,.74,tint.b));
    let cold = (1.-smoothstep(.33,.455,tint.g))*smoothstep(.59,.77,tint.b);
    var absorb = mix(vec3f(.227,.069,.054),vec3f(.223,.048,.025),tropic);
    absorb = mix(mix(absorb,vec3f(.225,.055,.037),cold),vec3f(.276,.326,.619),peat);
    var scatter = mix(vec3f(.051,.065,.075),vec3f(.031,.042,.052),tropic);
    scatter = mix(mix(scatter,vec3f(.041,.052,.062),cold),vec3f(.166,.166,.155),peat);
    let mu = saturate(frame.light_direction.y);
    let mt = refracted_light().y;
    let energy = (1.-fresnel(mu,AIR_WATER))*mu/mt;
    let ambient = sky_light()*(sky*sky);
    let beam = direct_light()*(sun*energy*PI_WATER);
    let local = vec3f(1.,.50,.21)*(torch*torch*torch*torch);
    let transmitted = beam*(mt/PI_WATER);
    let fraction = transmitted/max(vec3f(.0001),transmitted+SKY_TRANSMISSION*ambient+local);
    return Medium(absorb+scatter,scatter,ambient,beam,local,direct_light()*(sun*mu),fraction);
}

fn phase_hg(cosine: f32) -> f32 {
    let x = 1.+PHASE_G*PHASE_G-2.*PHASE_G*clamp(cosine,-1.,1.);
    return (1.-PHASE_G*PHASE_G)/(4.*PI_WATER*x*sqrt(x));
}

// Fits from the author's hemispheric sky and lower-lobe integrals.
fn sky_scatter(x: f32) -> f32 {
    let a = ((.01696749*x+.07358086)*x-.03354895)*x+.01416449;
    let b = (((1.33104810*x-.45644157)*x+.13661924)*x-.02132393)*x+.01009816;
    return a/b;
}

fn sky_secant(x: f32) -> f32 {
    let a = ((79.34827421*x-17.88119322)*x+4.19911073)*x+1.07437471;
    let b = ((66.54701774*x-15.95872771)*x+3.09648860)*x+1.;
    return a/b;
}

fn lower_lobe(y: f32) -> f32 {
    let z = y*y;
    let a = (2.30527892*z+7.93548750)*z+1.43690899;
    let b = (13.90657102*z+11.24825448)*z+1.;
    return .5-y*a/b;
}

struct Integral {
    value: vec3f,
    centre: vec3f,
}

// Factor out the brighter endpoint and use the series at equal path lengths.
fn path_integral(sigma: vec3f, len: f32, d0: f32, d1: f32) -> Integral {
    let x = sigma*abs(d1-d0);
    let decay = exp(-x);
    let ratio = (1.-decay)/max(x,vec3f(.0001));
    let centre = (ratio-decay)/max(vec3f(.0001),1.-decay);
    let s = min(x,vec3f(.06));
    let regular = x>=vec3f(.06);
    let weight = select(1.-s*(.5-s*(1./6.-s/24.)),ratio,regular);
    let moment = select(.5-s*(1./12.-s*s/720.),centre,regular);
    return Integral(len*exp(-sigma*min(d0,d1))*weight,moment);
}

fn lit_bed(bed: vec3f, m: Medium, depth: f32) -> vec3f {
    if depth<=0. { return bed; }
    let transport = m.extinction-PHASE_G*m.scatter;
    let mu = refracted_light().y;
    let beam = m.beam*(mu/PI_WATER)*exp(-transport*(depth/mu));
    let diffuse = m.sky*SKY_TRANSMISSION*exp(-transport*(depth*DIFFUSE_SECANT));
    let sky = max(.55,1.-depth/15.);
    let level = sky*sky;
    let original = m.sky*(level*(.6+.4*level))+m.down+m.local;
    let albedo = clamp(bed/max(original,vec3f(.015)),vec3f(0.),vec3f(.75));
    let returned = .474591*albedo*exp(-transport*(depth*3.));
    let submerged = (diffuse+beam+m.local)/(1.-returned);
    return max(vec3f(0.),bed+albedo*(submerged-original));
}

fn water_path(bed: vec3f, m: Medium, len: f32, d0: f32, d1: f32, ray: vec3f) -> vec3f {
    let x = 1.-clamp(ray.y,-1.,1.);
    let trans = exp(-m.extinction*len);
    let sec = sky_secant(x);
    let incident = path_integral(m.extinction,len,d0*sec,len+d1*sec);
    let weight = select(1.-incident.centre,incident.centre,len+(d1-d0)*sec>=0.);
    let depth = mix(vec3f(d0),vec3f(d1),weight);
    let field = m.sky*(.25*SKY_TRANSMISSION*DIFFUSE_SECANT)+m.beam/(4.*PI_WATER);
    let ambient = incident.value*(m.sky*sky_scatter(x)+field*min(vec3f(1.),m.scatter*depth*DIFFUSE_SECANT));
    let local = m.local*(1.-trans)/m.extinction;
    let substrate = lit_bed(bed,m,d1);
    let lower = lower_lobe(ray.y)*smoothstep(0.,.36,-ray.y);
    let bottom = substrate*lower*path_integral(m.extinction,len,max(.76*len,(d1-d0)*1.24),len).value;
    let sun = refracted_light();
    let direct = m.beam*phase_hg(dot(ray,sun))*path_integral(m.extinction,len,d0/sun.y,len+d1/sun.y).value;
    return substrate*trans+m.scatter*(ambient+local+bottom+direct);
}
