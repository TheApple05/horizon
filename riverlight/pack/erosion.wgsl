// Angais, Riverlight 1.0 lib/estuary.glsl. Texture colour stays in the
// strata atlas's space until erosion, rock and riverbed have all blended.
// The lighting normal controls grade. The face controls projection support.
fn chart_area(base: vec3f, face: vec3f) -> vec3f {
    let a=face*face;
    let b=base*base;
    let weights=(b*b+.25*a*a)*smoothstep(vec3f(.34),vec3f(.71),abs(face));
    return weights/max(.000001,dot(weights,vec3f(1.)));
}

struct Crest {
    axial: vec3f,
    corner: vec3f,
    fallback: vec3f,
    weight: vec4f,
}

fn crest(base: vec3f, face: vec3f) -> Crest {
    let h=abs(base.xz);
    let side=select(vec2f(-1.),vec2f(1.),base.xz>=vec2f(0.));
    let axial=select(vec3f(0.,0.,side.y),vec3f(side.x,0.,0.),h.x>=h.y);
    let corner=.7071067812*vec3f(side.x,0.,side.y);
    let run=length(h);
    let turn=smoothstep(-.070,.080,((h.x+h.y)*.7071067812-max(h.x,h.y))/max(.0001,run));
    let slope=smoothstep(.18,.36,run);
    var w=vec3f(slope*(1.-turn),slope*turn,1.-slope);
    // Use the projected area to reject a chart about to collapse on the
    // triangle. Cover only the remaining area with the dominant face axis.
    let toward=vec2f(dot(axial,face),dot(corner,face));
    let det=abs(vec3f(1.036*(vec2f(.972,1.044)*toward+.74*face.y),face.y));
    w*=smoothstep(vec3f(.54),vec3f(.60),det);
    let sum=dot(w,vec3f(1.));
    let keep=smoothstep(0.,.24,sum);
    let f=abs(face);
    let wall=select(vec3f(0.,0.,1.),vec3f(1.,0.,0.),f.x>=f.z);
    let best=select(wall,vec3f(0.,1.,0.),f.y>=max(f.x,f.z));
    return Crest(axial,corner,best,vec4f(w*(keep/max(1.e-8,sum)),1.-keep));
}

const SOIL_U=vec3f(.96,0.,.28);
const SOIL_V=vec3f(.28,0.,-.96);
const SOIL_DOWN=vec3f(0.,-1.,0.);

fn crest_basis(chart: Crest, i: i32) -> mat2x3f {
    if i<2 {
        let h=select(chart.corner,chart.axial,i==0);
        let u=1.036*vec3f(-h.z,0.,h.x);
        let v=.74*h+SOIL_DOWN*select(1.044,.972,i==0);
        return mat2x3f(u,v);
    }
    if i==2 || chart.fallback.y>.5 { return mat2x3f(SOIL_U,SOIL_V); }
    return mat2x3f(chart.fallback.zyx,SOIL_DOWN);
}

// One grade across all the projections on a lip. The root-only and
// fully covered endpoints avoid sampling an invisible material.
fn sward_sample(p: vec3f, uv: mat2x3f, base: vec3f, ray: vec3f, pixel: f32,
                relief: f32, cover: f32, tread: f32, top: f32) -> Soil {
    var turf: Soil;
    if cover>=.002 {
        turf=sediment(0u,p,uv[0],uv[1],base,ray,pixel,relief);
        if tread>.002 {
            let foot=sediment(1u,p,uv[0],uv[1],base,ray,pixel,relief*.76);
            turf=blend_soil(turf,foot,tread);
        }
        turf.color*=mix(vec3f(.86,.80,.77),vec3f(1.),top);
        if cover>.998 { return turf; }
    }
    let root=sediment(2u,p,uv[0],uv[1],base,ray,pixel,relief);
    if cover<.002 { return root; }
    let rim=saturate(cover+(cover-1.)*cover*(root.height-turf.height)*1.62);
    return blend_soil(root,turf,rim);
}

fn bar_sample(p: vec3f, uv: mat2x3f, base: vec3f, ray: vec3f, pixel: f32,
              relief: f32, layer: f32, sorting: f32) -> Soil {
    let u=uv[0];
    let v=uv[1];
    var bar: Soil;
    if layer>.001 {
        bar=sediment(5u,p,u,v,base,ray,pixel,relief);
        if sorting>.001 {
            let grit=sediment(3u,p,.60*u+.80*v,.60*v-.80*u,base,ray,pixel,relief);
            bar=blend_soil(bar,grit,sorting);
        }
        if layer>=.999 { return bar; }
    }
    let cliff=sediment(2u,p,u,v,base,ray,pixel,relief*.72);
    if layer<=.001 { return cliff; }
    let rim=saturate(layer+layer*(1.-layer)*(bar.height-cliff.height)*1.5);
    return blend_soil(cliff,bar,rim);
}

// Meadows and shore bars share the same tilted projections. Keep the
// axial, corner, top and fallback order because height blending is ordered.
fn soil_lip(p: vec3f, base: vec3f, face: vec3f, ray: vec3f, pixel: f32,
            relief: f32, lawn: bool, cover: f32, tread: f32, top: f32) -> Soil {
    let chart=crest(base,face);
    var field=Soil(vec3f(0.),.5,vec3f(0.),1.,.2);
    var mass=0.;
    for(var k=0;k<4;k++) {
        let w=chart.weight[k];
        if w<=0. { continue; }
        let uv=crest_basis(chart,k);
        var sample_soil: Soil;
        if lawn {
            sample_soil=sward_sample(p,uv,base,ray,pixel,relief,cover,tread,top);
        } else {
            sample_soil=bar_sample(p,uv,base,ray,pixel,relief,cover,tread);
        }
        mass+=w;
        field=blend_soil(field,sample_soil,w/max(1.e-8,mass));
    }
    if lawn {
        let boost=inverseSqrt(max(.5,dot(chart.weight,chart.weight)))-1.;
        let grass=mix(vec3f(94.,101.,49.),vec3f(100.,78.,54.),tread)*mix(vec3f(.86,.80,.77),vec3f(1.),top);
        let mean=mix(vec3f(102.,78.,56.),grass,cover)/255.;
        field.color=saturate(field.color+.63*boost*(field.color-mean));
        field.slope*=1.+boost*.83;
    }
    return field;
}

// weights = (material seam, water exposure), both interpolated from the
// terrain corners. id uses Riverlight's block.properties numbering.
fn erosion(input: MaterialInput, base: vec3f, face: vec3f,
           weights: vec2f, id: u32, current: Rock) -> Rock {
    let d=length(input.position);
    if d>=63. { return current; }
    let coast=smoothstep(.025,.586,weights.y);
    let seam=smoothstep(.1,.94,weights.x);
    let edge=max(coast,seam);
    var blend=1.-smoothstep(28.,63.,d);
    if id==31u { blend*=edge; }
    if id==2u { blend*=max(edge,.36+.64*(1.-smoothstep(0.,.49,weights.y))); }
    if blend<=0. { return current; }

    let p=input.position+frame.camera_position;
    let ray=input.position*inverseSqrt(max(1.e-10,dot(input.position,input.position)));
    let facing=max(.16,abs(dot(ray,base)));
    let pixel=max(.00001,2.*d/(frame.resolution.y*abs(frame.projection[1].y)*sqrt(facing)));
    let relief=(1.-smoothstep(4.,12.5,d))*smoothstep(.062,.35,facing)*RELIEF_SCALE;
    let q=p.xz+vec2f(.308,-.652)*p.y;
    let bands=cloud_field(q/71.);
    let detail=cloud_field(q/11.);
    let cells=cloud_field(q/4.5).ba;
    let grain=(detail.b-.5)*.51+(detail.a-.5)*.63+(cells.x-.5)*.29;
    let broken=(bands.b-.5)*.60+(bands.a-.5)*.75+grain*.73+(cells.y-.5)*.31;
    let shore=smoothstep(.57,.89,edge)*smoothstep(-.31,-.07,base.y);
    let line=saturate(.19+.57*coast+.18*seam+grain*1.67+(detail.g-.5)*.2);
    let sorting=line*(1.-smoothstep(15.,29.,d));
    var soil=Soil(current.color,.48,vec3f(0.),1.,current.gloss);
    if id==1u && base.y>-.3 && edge<.001 {
        let tuft=cloud_field((p.xy+vec2f(-.458,.862)*p.z)/6.7).ba-.5;
        let patchiness=.135*(bands.a-.5)+.28*grain+.246*tuft.y+.19*tuft.x;
        let cover=smoothstep(.767,.925,base.y+patchiness);
        let top=smoothstep(.69,.972,base.y);
        let tread=.9*smoothstep(.044,.30,broken)*top;
        soil=soil_lip(p,base,face,ray,pixel,relief,true,cover,tread,top);
    } else if shore<.999 {
        let wt=chart_area(base,face);
        let deposition=smoothstep(-.36,.18,base.y);
        let area=smoothstep(.05,.96,edge+grain*.59)*deposition;
        if wt.y>.001 {
            let deposited=select(max(area,coast*.86*deposition),deposition,id==30u);
            if deposited<1. {
                var kind=2u;
                if base.y>=-.32 {
                    if id==1u { kind=0u; }
                    if id==29u || id==31u { kind=4u; }
                    if id==30u { kind=5u; }
                }
                soil=sediment(kind,p,SOIL_U,SOIL_V,base,ray,pixel,relief);
                if kind==0u {
                    let wear=smoothstep(.02,.30,broken+.19*seam);
                    if wear>.002 {
                        let foot=sediment(1u,p,SOIL_U,SOIL_V,base,ray,pixel,relief*.76);
                        soil=blend_soil(soil,foot,wear*.91);
                    }
                    let visible=.22*(1.-edge)*smoothstep(.53,.95,abs(face.y));
                    soil.color=mix(soil.color,current.color,visible);
                }
            }
            if deposition>.001 && (area>.001 || id==30u || coast>.001) {
                var bar=sediment(5u,p,SOIL_U,SOIL_V,base,ray,pixel,relief);
                if line>.001 && d<29. {
                    let grit=sediment(3u,p,vec3f(.8,0.,-.6),vec3f(-.6,0.,-.8),base,ray,pixel,relief);
                    bar=blend_soil(bar,grit,sorting);
                }
                soil=blend_soil(soil,bar,deposited);
            }
        }
        if wt.y<.999 {
            var cliff=soil;
            if wt.x>.0002 { cliff=sediment(2u,p,vec3f(0.,0.,1.),SOIL_DOWN,base,ray,pixel,relief); }
            if wt.z>.0002 {
                let other=sediment(2u,p,vec3f(1.,0.,0.),SOIL_DOWN,base,ray,pixel,relief);
                cliff=blend_soil(cliff,other,wt.z/max(.0001,wt.x+wt.z));
            }
            let lip=smoothstep(.08,.70,wt.y)*.25*area;
            if lip>.001 { cliff=blend_soil(cliff,soil,lip); }
            soil=blend_soil(cliff,soil,wt.y);
        }
    }
    if shore>.001 {
        let layer=smoothstep(.18,.79,base.y+.24*grain+.21*(bands.a-.5));
        let lip=soil_lip(p,base,face,ray,pixel,relief,false,layer,sorting,0.);
        if shore>=.999 { soil=lip; } else { soil=blend_soil(soil,lip,shore); }
    }

    let wet=coast*smoothstep(.11,.91,coast+grain*.65);
    let tone=soil.color*(.995+.33*(bands.a-.5)+.19*(detail.b-.5))*(1.-.12*wet);
    let slope=soil.slope-base*dot(soil.slope,base);
    let mapped=normalize(base+slope*(.84+.23*edge));
    let normal=normalize(mix(current.normal,select(base,mapped,USE_NORMALS),blend));
    let occlusion=clamp(pow(input.ao,1./2.2),.08,1.)*soil.ao;
    return Rock(mix(current.color,tone,blend),normal,mix(current.ao,occlusion,blend),
                mix(current.gloss,soil.gloss+.14*wet,blend));
}
