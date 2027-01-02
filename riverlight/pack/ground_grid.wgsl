// Derive shared normals and bed coverage at the same eight-cell corners as
// the CPU mesher. Walk one column at a time so adjacent layers share taps.
fn ground_ring(cell: vec3i) -> vec4f {
    var mask = vec4f(0.);
    for(var k=0;k<4;k++) {
        let b=block_at(cell+vec3i(k&1,0,k>>1));
        let m=b.material;
        let terrain=m==4u || m==5u || m==10u || m==11u || m==12u;
        mask[k]=select(select(0.,1.,terrain),-1.,b.fluid==BLOCK_FLUID_WATER);
    }
    return mask;
}

fn compute(input: ComputeInput) {
    let xz=vec2i(input.cell.xy);
    let origin=block_cell(-frame.camera_fraction+vec3f(.5))-vec3i(57,17,57)+vec3i(xz.x,0,xz.y);
    var lower=ground_ring(origin);
    for(var y=0;y<32;y++) {
        let upper=ground_ring(origin+vec3i(0,y+1,0));
        let a=max(lower,vec4f(0.));
        let b=max(upper,vec4f(0.));
        let sums=a+b;
        let gradient=vec3f(dot(sums,vec4f(1.,-1.,1.,-1.)),dot(a-b,vec4f(1.)),dot(sums,vec4f(1.,1.,-1.,-1.)));
        let count=dot(sums,vec4f(1.));
        let water=dot(max(-lower,vec4f(0.))+max(-upper,vec4f(0.)),vec4f(1.));
        let cover=water/max(1.,8.-count);
        let axis=gradient*inverseSqrt(max(.001,dot(gradient,gradient)));
        textureStore(ground_grid,xz+vec2i(0,112*y),vec4f(axis,cover));
        lower=upper;
    }
}
