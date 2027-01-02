// Eight cells per word, in x-major order. The first byte is opaque
// occupancy. The next two bytes are the bit planes of the fixture type.
// Mark changes by direct comparison, including edits to a loaded section.
fn compute(input: ComputeInput) {
    let index = input.cell.x;
    let first = index<<3u;
    let base = block_cell(-frame.camera_fraction+vec3f(.5))-vec3i(16);
    let row = base+vec3i(vec3u(first&31u,(first>>5u)&31u,first>>10u));
    var bits = 0u;
    for(var i=0u;i<8u;i++) {
        let b = block_at(row+vec3i(i32(i),0,0));
        let m = b.material;
        if m>=20u && m<=22u {
            let kind = m-19u;
            bits |= ((kind&1u)<<8u | (kind>>1u)<<16u)<<i;
        } else if b.filled && b.fluid==BLOCK_FLUID_NONE && m!=1u && m!=2u && (m<6u || m>9u) && m<20u {
            bits |= 1u<<i;
        }
    }
    let changed = (light_cells[index]&0xffffffu)!=bits;
    light_cells[index] = bits | (u32(changed)<<31u);
}
