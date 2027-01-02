// Four 129² slope fields with a wrapped border, recovered from the original
// 16×16 time atlas. Do the carrier rotation once per texel, before terrain.
fn compute(input: ComputeInput) {
    if !input.in_bounds { return; }
    let xy = input.cell.xy;
    let band = xy.x / 129u + 2u * (xy.y / 129u);
    let sub = xy % vec2u(129u);
    let cycle = fract(frame.time / vec4f(25., 15., 7.2, 1.5)[band]);
    let index = cycle * 64.;
    let i = u32(index);
    let a = 64u * band + i;
    let b = 64u * band + ((i + 1u) & 63u);
    let p = sub + vec2u(a & 15u, a >> 4u) * 129u;
    let q = sub + vec2u(b & 15u, b >> 4u) * 129u;
    let data = mix(textureLoad(rl_spectrum, p, 0), textureLoad(rl_spectrum, q, 0), fract(index));
    let rms = vec4f(0.0065, 0.0165, 0.0245, 0.0155)[band];
    let envelope = (data * 255. - 128.) * (rms / 30.);
    let angle = 6.28318530718 * fract(vec4f(26.,30.,28.,20.)[band] * cycle);
    let slope = cos(angle) * envelope.xy + sin(angle) * envelope.zw;
    textureStore(wave_phase, xy, vec4f(slope, 0., 1.));
}
