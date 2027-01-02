// Project Riverlight's clear atmosphere once per view, before the material pass.
// One group integrates the 8 x 12 mirrored Gauss-Legendre grid of lib/skylight.glsl.
const ELEVATION = array<f32,8>(.0198550718,.1016667613,.2372337950,.4082826788,
                              .5917173212,.7627662050,.8983332387,.9801449282);
const EL_WEIGHT = array<f32,8>(.4049141452,.8895241378,1.2548265835,1.4507351335,
                              1.4507351335,1.2548265835,.8895241378,.4049141452);
const AZIMUTH = array<f32,12>(.0092196829,.0479413718,.1150486629,.2063410229,
                             .3160842505,.4373832957,.5626167043,.6839157495,
                             .7936589771,.8849513371,.9520586282,.9907803171);
const AZ_WEIGHT = array<f32,12>(.2830520183,.6416359560,.9604699713,1.2190045603,
                               1.4009552192,1.4948822749,1.4948822749,1.4009552192,
                               1.2190045603,.9604699713,.6416359560,.2830520183);

var<workgroup> terms: array<array<vec3f,96>,6>;

fn compute(input: ComputeInput) {
    let id = input.local;
    let i = id%12u;
    let j = id/12u;
    let planar = normalize(vec3f(frame.sun_direction.xz,1.e-6)).xy;
    let axis = select(vec2f(1.,0.),planar,dot(planar,planar)>=.5);
    let side = vec2f(-axis.y,axis.x);
    let y = ELEVATION[j];
    let r = sqrt(1.-y*y);
    let phi = 3.141592653589793*AZIMUTH[i];
    let x = r*cos(phi);
    let z = r*sin(phi);
    let w = vec3f(x*axis+z*side,y).xzy;
    let light = atmosphere(w)*(EL_WEIGHT[j]*AZ_WEIGHT[i]/1536.);
    terms[0][id] = light*(3.+15.*z*z);
    terms[1][id] = light*(16.*x);
    terms[2][id] = light*(16.*y);
    terms[3][id] = light*(15.*(x*x-z*z));
    terms[4][id] = light*(15.*(y*y-z*z));
    terms[5][id] = light*(30.*x*y);
    workgroupBarrier();

    // One lane per coefficient preserves the original accumulation order.
    if id<6u {
        var sum = vec3f(0.);
        for(var k=0u;k<96u;k++) { sum += terms[id][k]; }
        terms[id][0] = sum;
    }
    workgroupBarrier();
    if id<6u {
        let zenith = max(vec3f(.0005),2.*terms[2][0]);
        let anchor = sky_light();
        let luma = vec3f(.2126,.7152,.0722);
        let scale = dot(anchor,luma)/max(.001,dot(zenith,luma));
        let gain = mix(anchor/zenith,vec3f(scale),.47);
        daylight[id] = vec4f(gain*terms[id][0],0.);
    }
}
