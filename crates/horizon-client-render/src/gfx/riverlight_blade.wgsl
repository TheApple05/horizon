// Riverlight Blades by Angais, meadow.vert (ce76e9c), adapted to Horizon's
// indexed patch instances. Both the camera and shadow entry points call this.
// Each index names one of five pairs of vertices along the same rooted arc.
struct BladeInput {
    @builtin(vertex_index) index: u32,
    @location(0) a: vec4f, // section translated to camera space, seed
    @location(1) b: vec4f, // continuous projected population
    @location(2) c: vec4f, // packed sky + block light
    @location(3) d: vec4f, // riparian grid, dry exposure or ledge mask
    @location(4) material: vec2u,
}

struct BladePoint {
    position: vec3f,
    normal: vec3f,
    color: vec4f,
    uv: vec2f,
    light: vec2f,
    layer: u32,
    live: bool,
    ao: f32,
    roughness: f32,
}

const BLADE_TAU = 6.28318530718;

fn blade_hash(seed: u32) -> u32 {
    let x = (seed ^ (seed >> 15u)) * 0x7fb8a53du;
    let y = (x ^ (x >> 17u)) * 0x80e7c42bu;
    return y ^ (y >> 14u);
}

fn blade_bytes(h: u32) -> vec4f {
    return (vec4f((vec4u(h) >> vec4u(0, 8, 16, 24)) & vec4u(255)) + .5) / 256.;
}

// The sprite is neutral. The species palette is linear and the native
// shader pack converts terrain colours and occlusion from gamma on input.
fn blade_point(q: BladeInput, position: vec3f, normal: vec3f, albedo: vec3f,
    side: f32, t: f32, ao: f32, roughness: f32) -> BladePoint {
    let light = u32(q.c.w);
    let encoded = pow(vec4f(albedo, ao), vec4f(1. / 2.2));
    return BladePoint(position, normalize(normal), vec4f(encoded.rgb, 1.),
        vec2f(.5 + .5 * side, 1. - t), vec2f(f32(light & 255u), f32(light >> 8u)),
        q.material.x, true, encoded.a, roughness);
}

// Sample the two triangles across A-C, preserving the deformed surface.
fn blade_weights(ps: vec2f) -> vec4f {
    return vec4f(1. - max(ps.x, ps.y), max(0., ps.x - ps.y),
                 min(ps.x, ps.y), max(0., ps.y - ps.x));
}

fn blade_root(q: BladeInput, w: vec4f) -> vec3f {
    return q.a.xyz * w.x + q.b.xyz * w.y + q.c.xyz * w.z + q.d.xyz * w.w;
}

fn blade_face(q: BladeInput, ps: vec2f) -> vec3f {
    let tx = select(q.c.xyz - q.d.xyz, q.b.xyz - q.a.xyz, ps.x > ps.y);
    let tz = select(q.d.xyz - q.a.xyz, q.c.xyz - q.b.xyz, ps.x > ps.y);
    let face = cross(tz, tx);
    return face * inverseSqrt(max(1.e-9, dot(face, face)));
}

// Ledge mats carry four independent growth weights. Along-contour shoots
// shorten over exposed rock and use the same wind phase as the meadow.
fn blade_ridge(q: BladeInput, i: u32, row: u32, side: f32, life: f32,
    clock: f32, wind: f32, camera_xz: vec2f) -> BladePoint {
    let mask = u32(q.d.w) - 2u;
    let shelter = vec4f((vec4u(mask) >> vec4u(0, 3, 6, 9)) & vec4u(7)) / 7.;
    let id = blade_hash(u32(q.a.w) + i * 0xbcb5249fu + 0xbaef159du);
    let a = blade_bytes(id);
    let b = blade_bytes(blade_hash(id));
    let c = blade_bytes(blade_hash(id ^ 0xda3f6285u));
    let bary = blade_weights(a.xy);
    let retained = dot(shelter, bary);
    let up = blade_face(q, a.xy);
    let live = life * smoothstep(.004, .25, retained - .64*b.x) * smoothstep(.42, .56, up.y);
    if live < .003 { return BladePoint(); }
    let root = blade_root(q, bary);
    let t = f32(row) * .25;
    let p = root.xz + camera_xz;
    let lay = sin(dot(p, vec2f(653., 369.)) * (BLADE_TAU/1024.));
    var chain = vec3f(up.z + .18 + .08*lay, 0., -up.x + .11*lay);
    chain -= up * dot(chain, up);
    chain *= inverseSqrt(max(1.e-7, dot(chain, chain)));
    var random = vec3f(cos(b.y*BLADE_TAU), 0., sin(b.y*BLADE_TAU));
    random -= up * dot(random, up);
    let along = normalize(random + chain * select(-.83, .83, c.w > .5));
    let breeze = sin(dot(p, vec2f(102., 66.)) * (BLADE_TAU/1024.) - clock*wind*(BLADE_TAU*768./3600.));
    let tip = .034 + .052*c.x + .015*retained;
    let extent = tip * (.58 + .42*live) * (.69 + .31*retained);
    let lean = .28 + .38*b.w + .10*lay + .063*breeze*min(1., wind);
    let base = up*.89 + along*lean;
    let acceleration = along*(.37 + .20*c.y) - up*(.29 + .28*a.z);
    let arc = extent*t*(base + t*acceleration);
    let tangent = normalize(base + 2.*t*acceleration);
    let lateral = normalize(cross(up, along));
    let normal = cross(lateral, tangent);
    let taper = .038 + (1. - t*t)*(.80 + .58*t);
    let width = (.0026 + .0037*a.w) * mix(1., 2., smoothstep(4., 24., length(root)));
    let point = root - up*.0033 + arc + lateral*(width*side*taper*live);
    let old = smoothstep(.71, .95, b.z + .13*lay - .07*retained);
    let young = mix(vec3f(.037, .062, .015), vec3f(.153, .171, .037), c.z);
    let albedo = mix(young, vec3f(.218, .155, .052), old*(.51 + .39*t)) * (.50 + .66*t);
    return blade_point(q, point, normal + lateral*(side*.46), albedo,
        side, t, .42 + .53*t, .69 + .13*c.y);
}

fn riverlight_blade(input: BladeInput, clock: f32, rain: f32, wind: f32,
    density: f32, camera_xz: vec2f) -> BladePoint {
    let i = input.index / 10u;
    let row = (input.index % 10u) >> 1u;
    let side = f32(input.index & 1u) * 2. - 1.;
    let population = input.b.w;
    let live = saturate((population - f32(i)) / max(.9, .22*population));
    if live < .003 { return BladePoint(); }
    if input.d.w >= 2. {
        return blade_ridge(input, i, row, side, live, clock, wind, camera_xz);
    }
    let riparian = step(.5, input.d.w);
    let wet = riparian > .5;
    let code = max(0., -input.d.w);
    let exposure = fract(code);
    let level = select(floor(code), (input.d.w - .75) * 8., wet);
    let grid = 1. + level + step(1.5, level);

    // Crowns share a height trait. A fixed prefix of the sequence survives
    // changes of distance and density, with no repositioning across buckets.
    let clusters = select(select(3u, 4u, wet), select(12u, 16u, wet), grid < 3.);
    let parents = select(clusters, select(47u, 64u, wet), grid < 1.5);
    let seed = u32(input.a.w);
    let tuft = blade_bytes(blade_hash(seed + (i % parents)*0x69d8ba75u));
    let id = blade_hash(seed + i*0xbcb5249fu + 0x9fe5b141u);
    let a = blade_bytes(id);
    let b = blade_bytes(blade_hash(id));
    let c = blade_bytes(blade_hash(id ^ 0xda3f6285u));
    let knot = tuft.xy + (a.xy + b.xy - 1.) * (mix(.049, .135, tuft.z)*grid);
    let ps = abs(1. - abs(1. - select(knot, a.xy, c.x >= .63)));
    let root = blade_root(input, blade_weights(ps));
    let face = blade_face(input, ps);
    let life = live * smoothstep(.06, .23, face.y);
    if life < .003 { return BladePoint(); }

    // Periodic phases retain sub-block detail even at the world border.
    let p = root.xz + camera_xz;
    let phase = vec4f(dot(p, vec2f(79., -141.)), dot(p, vec2f(191., 217.)),
                      dot(p, vec2f(-397., 419.)), dot(p, vec2f(1011., 701.))) * (BLADE_TAU/1024.);
    let habitat = sin(phase);
    let growth = saturate(.50 + dot(habitat, vec4f(.22, .23, .16, .12)) + .13*riparian);
    let youth = smoothstep(.04, .69, dot(habitat, vec4f(.09, .27, -.23, .31)) + .28*tuft.x + .19*riparian);
    let drying = saturate(.31 + .20*habitat.x - .17*habitat.y + .12*habitat.z + .61*(tuft.w - .5) - .23*youth);
    let low = smoothstep(.09, .59, dot(habitat, vec4f(.19, -.13, .34, .19)) + .47*(1. - tuft.z));
    let laid = smoothstep(.28, .78, dot(habitat, vec4f(-.15, .22, .11, -.39)) + .26*(1. - tuft.z)) * (.56 + .44*riparian);
    let retained = 1. - smoothstep(0., max(1., density * (select(435., 560., wet) / (grid*grid))), f32(i));
    let basal = smoothstep(.34, .72, c.x - .115*retained);
    let litter = step(.85, b.z) * smoothstep(.49, .85, c.y) * basal;
    let straw = max(litter, smoothstep(.73, 1.10, drying + .47*b.z)) * (1. - exposure);
    let tall = step(.74, tuft.z) * smoothstep(.78, .97, c.y) * (1. - basal) * (1. - exposure);
    let seed_head = tall > .94 && a.z > .42 && tuft.w > .29;
    var height = (.096 + .148*growth + .033*riparian) * mix(.47, 1.41, smoothstep(.02, 1., tuft.z))
                 * (.65 + .83*a.z) * (1. - .44*basal) + .096*tall;
    height *= .62 + .38*smoothstep(-.05, .33, growth);
    if seed_head { height = .27 + .25*growth + .156*b.y + .061*riparian; }
    height *= 1. - low*(.18 + .26*riparian);
    height = min(height*(1. - .78*exposure), mix(.75, .058, smoothstep(.025, .49, exposure)));
    height *= mix(.67, 1., live);
    let mature = saturate(.17 + .51*drying + .46*c.w - .15*riparian);
    let culm = array<f32, 5>(0., .61, .80, .94, 1.);
    let t = select(f32(row)*.25, culm[row], seed_head);
    var theta = .044 + .588*b.x*b.x + .30*basal + .43*litter + .46*laid*(1. - basal);
    var curve = (.21 + 1.53*b.y*b.y + .45*basal + .28*straw + .42*laid) * (1. - .72*tall);
    curve = mix(curve, .71 + .53*a.y, litter);
    if seed_head { theta = .05 + .27*b.x; curve = .14 + .46*b.y; }
    let bearing = mix(a.w*BLADE_TAU, 3. + 1.8*habitat.x + 1.6*habitat.y, .79*laid);
    let axis = vec2f(cos(bearing), sin(bearing));

    // Integrate the curvature in the plane normal to the rooted tangent.
    // The series for small angles keeps nearly straight blades inextensible.
    let time = wind*clock*(BLADE_TAU/3600.);
    let air = sin((p.x*102. + p.y*66.)*(BLADE_TAU/1024.) - time*768.);
    let eddy = sin(phase.z + time*1296.) + .57*sin(phase.w - time*2432.);
    let force_scale = select(0., mix(.115, .338, rain), wind > 0.);
    let flow = vec2f(.52 + .70*air + .31*eddy, .16 + .28*air - .33*eddy) * force_scale;
    let lean = face.xz * (.29 + .27*riparian);
    let start = axis*sin(theta) + lean;
    let base = normalize(vec3f(start.x, cos(theta), start.y));
    let front = normalize(cross(vec3f(-axis.y, 0., axis.x), base));
    let force = vec3f(flow.x, 0., flow.y);
    let curvature = 2.*(force - base*dot(force, base)) - curve*front;
    let k = sqrt(max(1.e-8, dot(curvature, curvature)));
    let bend = curvature / k;
    let half_angle = .5*k*t;
    let h = sin(half_angle);
    var s = 2.*h*cos(half_angle);
    let one_minus_cos = 2.*h*h;
    let q2 = 4.*half_angle*half_angle;
    if q2 < .25 {
        s = 2.*half_angle*(1. - q2*(.166666667 - q2*(.008333333 - .000198413*q2)));
    }
    let tangent = base*(1. - one_minus_cos) + bend*s;
    let arc = (height/k)*(base*s + bend*one_minus_cos);
    let n0 = front - dot(bend, front)*(bend*one_minus_cos + base*s);
    let twist = (c.z - .5)*1.77 + (b.w - .5)*2.28*t;
    let norm = n0*cos(twist) + cross(tangent, n0)*sin(twist);
    let lateral = cross(tangent, norm);
    var width = mix(.0017, .0053, c.w)*(.90 + .29*growth + .21*basal);
    if seed_head { width = .0033 + .0032*mature; }
    width *= mix(1., 1.62, smoothstep(3., 16., length(root)));
    let kernel = array<f32, 5>(.323, .231, .89, 1., .092);
    let taper = select(.023 + (1. - t*t)*(.81 + .56*t), kernel[row], seed_head);
    let point = root + arc - face*.013 + lateral*(side*taper*width*life);

    var green = mix(vec3f(.042, .068, .011), vec3f(.287, .327, .036), .38*tuft.w + .49*c.y + .13*growth);
    green *= mix(vec3f(.87, .99, .90), vec3f(1.29, 1.06, 1.), drying);
    green *= mix(vec3f(1.), vec3f(.69, .94, 1.43), youth);
    let ochre = mix(vec3f(.24, .138, .025), vec3f(.62, .468, .185), b.x);
    let dry_tip = smoothstep(.66, 1.06, t + .50*b.y - .27)*(.19 + .53*drying - .10*youth);
    var albedo = mix(green, ochre, straw + (1. - straw)*dry_tip) * mix(.42, 1.24, sqrt(t));
    albedo *= mix(vec3f(1.), vec3f(.54, .77, .94), exposure);
    if seed_head {
        let husk = mix(vec3f(.224, .286, .087), vec3f(.69, .46, .177), mature);
        albedo = mix(albedo, husk, smoothstep(.62, .85, t));
    }
    var blade = blade_point(input, point, norm + lateral*(side*.47), albedo,
        side, t, .29 + .71*smoothstep(0., .68, t), .432 + .19*straw + .18*b.w);
    // The opaque blade sprite has uniform coverage. Encode seed heads in
    // a separate UV interval for the kernel pattern in the material pass.
    if seed_head { blade.uv.y -= 2.; }
    return blade;
}
