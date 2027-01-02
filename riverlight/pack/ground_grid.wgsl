// Angais, Riverlight Landforms SectionMesh. Match the exposed faces at each
// eight-block corner. IDs 29..42 distinguish natural blocks sharing a sprite.
// Each workgroup loads a 9 x 9 x 5 tile once, including the positive halo.
// It emits the 8 x 8 x 4 corner records shared by all the terrain fragments.
var<workgroup> ground_tile: array<i32,405>;

fn fill_ground(local: u32, origin: vec3i) {
    let cell=origin+vec3i(i32(local%9u),i32(local/81u),i32(local/9u%9u));
    let block=block_at(cell);
    let m=i32(block.material);
    let terrain=m==4 || m==5 || m==10 || m==11 || (m>=29 && m<=42);
    let water=block.fluid==BLOCK_FLUID_WATER && (m==0 || m==8);
    ground_tile[local]=select(select(0,m,terrain),-1,water);
}

fn ground_ring(i: u32) -> vec4i {
    return vec4i(ground_tile[i],ground_tile[i+1u],ground_tile[i+9u],ground_tile[i+10u]);
}
fn sandy_tip(cell: vec3i, lower: vec4i) -> u32 {
    if !any(lower==vec4i(29)) || dot(select(vec4f(0.),vec4f(1.),lower>vec4i(0)),vec4f(1.))!=1. { return 0u; }
    var offset=vec3i(0);
    for(var i=0;i<4;i++) {
        if lower[i]==29 { offset=vec3i(i&1,0,i>>1); }
    }
    var sand=0;
    var soil=0;
    for(var i=0;i<4;i++) {
        let step=select(vec3i(1,0,0),vec3i(0,0,1),i>1)*select(-1,1,(i&1)==1);
        let m=block_at(cell+offset+step).material;
        sand+=select(0,1,m==29u || m==32u);
        soil+=select(0,1,m==10u || m==11u || m==5u || m==33u || m==34u);
    }
    if soil==0 || sand>=2 { return 0u; }
    return select(select(2u,3u,soil>=2),1u,sand==1);
}

fn exposed(ids: vec4i, solid: vec4f, adjacent: vec4f) -> vec4f {
    let faces=solid*(3.-solid.yxwz-solid.zwxy-adjacent);
    let rough=(ids==vec4i(4)) | ((ids>=vec4i(36)) & (ids<=vec4i(38)));
    let soil=select(faces,vec4f(0.),rough | ((ids>=vec4i(39)) & (ids<=vec4i(40))));
    let stone=select(vec4f(0.),faces,rough);
    let low=select(vec4f(64.),vec4f(ids),faces>vec4f(0.));
    let high=select(vec4f(0.),vec4f(ids),faces>vec4f(0.));
    return vec4f(dot(soil,vec4f(1.)),dot(stone,vec4f(1.)),
                 min(min(low.x,low.y),min(low.z,low.w)),max(max(high.x,high.y),max(high.z,high.w)));
}

// Angais, Landforms SectionMesh.java:282-311 and Surface.java:43-56,206.
// Use the same natural ground IDs as ground_ring. An occupied non-terrain
// cell blocks the second-step test unless it is one of the soft plants.
fn cliff_earth(cell: vec3i) -> i32 {
    let block=block_at(cell);
    let m=block.material;
    if m==4u || m==5u || m==10u || m==11u || (m>=29u && m<=42u) { return 1; }
    if !block.filled || m==2u || m==7u || m==9u { return 0; }
    return -1;
}

// cell is the northwest lower block, one below the corner. The binary
// occupancy rings a and b and their gradient are already in ground_grid.
fn ground_cliff(cell: vec3i, a: vec4f, b: vec4f, gradient: vec3f, water: f32) -> f32 {
    // Skip wet, horizontal, inverted and disconnected corners, as ledge()
    // is called only on an upturned or vertical dry surface.
    if water>0. || all(gradient.xz==vec2f(0.)) || any(b>a) { return 0.; }
    if all(a==b) { return 1.; }
    let rising=any(b>vec4f(0.));
    if rising && any(a==vec4f(0.)) { return 218./255.; }
    let probes=select(1.-a,b,rising);
    let want=select(0,1,rising);
    var exposure=0.;
    for(var i=0;i<4;i++) {
        if probes[i]==0. { continue; }
        let x=i&1;
        let z=i>>1;
        let p=cell+vec3i(x,select(-1,2,rising),z);
        let earth=cliff_earth(p);
        if earth==want { return select(247.,221.,rising)/255.; }
        if earth<0 { continue; }
        if cliff_earth(p+vec3i(x*2-1,0,0))==want || cliff_earth(p+vec3i(0,0,z*2-1))==want {
            exposure=92./255.;
        }
    }
    return exposure;
}

fn compute(input: ComputeInput) {
    // The material shader reads the true uploaded grid origin. This remains
    // consistent if a new chunk is still being prepared after the camera moves.
    let v=input.cell;
    let start=vec3i(v.xzy & vec3u(0xfffffff8u,0xfffffffcu,0xfffffff8u));
    let i=input.local;
    fill_ground(i,start);
    if i<149u { fill_ground(i+256u,start); }
    workgroupBarrier();

    let index=3u+v.x+192u*(v.y+192u*v.z);
    if index==3u {
        let origin=block_grid.xyz+vec3f(1.);
        ground_grid[0]=bitcast<u32>(origin.x);
        ground_grid[1]=bitcast<u32>(origin.y);
        ground_grid[2]=bitcast<u32>(origin.z);
    }
    let cell=vec3i(v.xzy);
    let k=(v.x&7u)+9u*(v.y&7u)+81u*(v.z&3u);
    let lower=ground_ring(k);
    let upper=ground_ring(k+81u);
    let a=select(vec4f(0.),vec4f(1.),lower>vec4i(0));
    let b=select(vec4f(0.),vec4f(1.),upper>vec4i(0));
    let sums=a+b;
    let gradient=vec3f(dot(sums,vec4f(1.,-1.,1.,-1.)),dot(a-b,vec4f(1.)),dot(sums,vec4f(1.,1.,-1.,-1.)));
    let wet=select(select(0u,1u,any(lower<vec4i(0))),2u,any(upper<vec4i(0)));
    // Three signed gradients (-4..4), water 0/1/2, soil 0..32, a 3-bit
    // seam index and cliff strength 0..255 fit in a single unsigned word.
    let g=vec3u(gradient+4.);
    let word=g.x | (g.y<<4u) | (g.z<<8u) | (wet<<12u);
    if all(sums==vec4f(0.)) || all(sums==vec4f(2.)) {
        ground_grid[index]=word | (32u<<14u);
        return;
    }
    let l=exposed(lower,a,b);
    let h=exposed(upper,b,a);
    let soil_faces=l.x+h.x;
    let stone_faces=l.y+h.y;
    let soil=select(32u,u32(32.*soil_faces/max(1.,soil_faces+stone_faces)+.5),stone_faces>0.);
    var seam=select(0u,4u,min(l.z,h.z)<max(l.w,h.w));
    if seam==0u && wet==1u { seam=sandy_tip(cell,lower); }
    let cliff=ground_cliff(cell,a,b,gradient,f32(wet));
    ground_grid[index]=word | (soil<<14u) | (seam<<20u) | (u32(cliff*255.+.5)<<23u);
}
