// One workgroup compacts the local volume in ascending cell order.
// Retain a stable list even if more than 63 fixtures are in range.
var<workgroup> row_counts: array<u32,128>;

fn compute(input: ComputeInput) {
    let row = input.local;
    let base = row<<5u;
    var found = 0u;
    var changed = 0u;
    var nonempty = 0u;
    for(var word=0u;word<32u;word++) {
        let bits = light_cells[base+word];
        let mask = ((bits>>8u)|(bits>>16u))&255u;
        nonempty |= u32(mask!=0u)<<word;
        changed |= bits>>31u;
        found += countOneBits(mask);
    }
    row_counts[row] = found|(changed<<31u);
    workgroupBarrier();
    if row==0u {
        var total = 0u;
        var dirty = 0u;
        for(var i=0u;i<128u;i++) {
            let count = row_counts[i];
            row_counts[i] = total;
            total += count&511u;
            dirty |= count>>31u;
        }
        fixtures[0] = min(63u,total);
        fixtures[64] = dirty;
    }
    workgroupBarrier();
    var slot = row_counts[row];
    for(var j=0u;j<32u;j++) {
        if slot>=63u || nonempty==0u { break; }
        let index = base+firstTrailingBit(nonempty);
        let bits = light_cells[index];
        var mask = ((bits>>8u)|(bits>>16u))&255u;
        for(var i=0u;i<8u;i++) {
            if mask==0u || slot>=63u { break; }
            let bit = firstTrailingBit(mask);
            let planes = bits>>bit;
            let kind = ((planes>>8u)&1u)|((planes>>15u)&2u);
            fixtures[1u+slot] = (index<<3u)|bit|(kind<<15u);
            mask &= mask-1u;
            slot++;
        }
        nonempty &= nonempty-1u;
    }
}
