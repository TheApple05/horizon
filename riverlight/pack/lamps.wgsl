// Compact the 32^3 view neighbourhood into a stable list of 63 fixtures.
// One group owns the prefix sums, so arrival order never decides which
// torch wins a slot. A packed cell has five bits per axis and a lamp kind.
var<workgroup> row_counts: array<u32, 128>;

fn compute(input: ComputeInput) {
    let row = input.local;
    let first = row << 8u;
    let base = block_cell(-frame.camera_fraction + vec3f(.5)) - vec3i(16);
    var found = 0u;
    var packed: array<u32,63>;
    for(var i=0u; i<256u; i++) {
        let key = first+i;
        let cell = vec3u(key & 31u, (key >> 5u) & 31u, key >> 10u);
        let kind = block_at(base+vec3i(cell)).material;
        if kind>=20u && kind<=22u {
            packed[found] = key | ((kind-19u)<<15u);
            found++;
            if found>=63u { break; }
        }
    }
    row_counts[row] = found;
    workgroupBarrier();
    var start = 0u;
    for(var i=0u; i<row; i++) { start += row_counts[i]; }
    if row==127u { fixtures[0] = min(63u,start+found); }
    for(var i=0u; i<found && start+i<63u; i++) {
        fixtures[1u+start+i] = packed[i];
    }
}
