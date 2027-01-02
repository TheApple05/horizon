// Angais, Riverlight 1.0 lib/scarp.glsl. A ledge and its wall share the
// same strata and cracks. Only the stone sheet has the extra bedding tilt.
fn scarp_layer(kind: u32, p: vec3f, chart: Crest, base: vec3f,
               ray: vec3f, pixel: f32, relief: f32) -> Soil {
    var layer=Soil(vec3f(.44),.5,vec3f(0.),.91,.24);
    var mass=0.;
    for(var k=0;k<4;k++) {
        let w=chart.weight[k];
        if w<=0. { continue; }
        let uv=crest_basis(chart,k);
        let v=uv[1]+select(0.,.094,kind==9u)*uv[0];
        let hit=sediment(kind,p,uv[0],v,base,ray,pixel,relief);
        mass+=w;
        layer=blend_soil(layer,hit,w/max(1.e-8,mass));
    }
    let mean=select(vec3f(97.,96.,60.),vec3f(123.,116.,106.),kind==9u)/255.;
    let boost=inverseSqrt(max(.5,dot(chart.weight,chart.weight)))-1.;
    layer.color=saturate(layer.color+.63*boost*(layer.color-mean));
    layer.slope*=1.+boost*.83;
    return layer;
}

// surface.fsh calls rlScarp, which supplies zero snow contact. Work in
// texture space until all terrain layers have been blended.
fn scarp(input: MaterialInput, base: vec3f, face: vec3f,
         cliff: f32, earth: f32, current: Rock) -> Rock {
    if cliff<.002 { return current; }
    let d=length(input.position);
    let p=input.position+frame.camera_position;
    let ray=input.position/max(.00001,d);
    let mu=abs(dot(base,ray));
    let pixel=max(.00001,2.*d/(frame.resolution.y*abs(frame.projection[1].y)*sqrt(max(.105,mu))));
    let relief=RELIEF_SCALE*(1.-smoothstep(3.,13.,d))*smoothstep(.15,.55,mu);

    // Independent axes keep the three disturbance scales from streaking.
    let fold=cloud_field((p.xz+p.y*vec2f(.31,-.85))/159.).ba-.486;
    let scar=cloud_field((p.zy+p.x*vec2f(-.52,.62)+1.4*fold)/46.).ba-.486;
    let chip=(cloud_field((p.xy+p.z*vec2f(.56,-.63)+.25*scar)/10.7).ba-.486)
        *(1.-smoothstep(.043,.16,pixel));
    let basin=cloud_field((p.xz+vec2f(.17,-.21)*p.y)/167.).ba-.486;
    let wear=cliff+cliff*(1.-cliff)*(.43-.95*basin.y+.86*scar.x+.51*chip.y);
    var amount=smoothstep(.02,.73,wear);
    if amount<=0. { return current; }
    let drip=cloud_field((vec2f(.72*p.y+.23*p.z,.81*p.x-.62*p.z+.07*p.y)+1.25*basin)/54.).ba-.486;
    let q=p+1.68*vec3f(fold,-.73*fold.x+.52*fold.y)
        +.46*vec3f(scar.yx,scar.y-.65*scar.x)+.041*chip.xyx;

    // Two families of fractures. Bound the width before filtering to
    // avoid discontinuities where the selected fracture plane changes.
    let dip=vec3f(.31,.88,-.36);
    let joint=vec3f(.79,-.26,.55);
    let spacing=vec2f(1.47,2.52);
    let band=vec2f(dot(q,dip),dot(q,joint))/spacing;
    let centre=.5+.51*(fract(floor(band)*vec2f(.618034,.414214)+vec2f(.18,.75))-.5);
    let s=(fract(band)-centre)*spacing;
    let edges=vec2f(.094,.069);
    let width=edges+min(.10,pixel*.69);
    var cut=1.-smoothstep(vec2f(0.),width,abs(s));
    cut*=smoothstep(vec2f(-.21,-.12),vec2f(.16,.18),scar.yx+chip*.38-fold*.47);
    cut*=min(vec2f(1.),edges/width*1.14);
    let seam=max(cut.x,cut.y);
    let flank=sign(s)*cut*smoothstep(vec2f(0.),.32*width,abs(s));
    let fissure=dip*flank.x+joint*flank.y;

    let chart=crest(base,face);
    var rock=scarp_layer(9u,p,chart,base,ray,pixel,relief);
    let ledge=max(0.,base.y);
    let deposition=smoothstep(-.36,.06,base.y);
    let hollow=.49-rock.height;
    let rill=.58*basin.x+.71*drip.y+.37*scar.y;
    let wet=smoothstep(-.2,.26,rill+.23*hollow+.08*chip.y);
    let scour=smoothstep(.14,.41,rill+.45*drip.x)*smoothstep(0.,.68,1.-ledge);
    let depth=.567*earth+.12*ledge-.183*cliff+.37*basin.y+.46*drip.x
        +.47*scar.x+.30*chip.y+.54*hollow+.17*seam-.24*scour;
    let mantle=deposition*smoothstep(.25,.55,depth);
    let moss=deposition*smoothstep(.22,.54,depth+.43*rill+.24*chip.x-.055);
    let cover=max(.76*mantle,.94*moss);
    let gain=clamp(.992+.29*fold.x+.25*scar.y+.13*chip.y,.75,1.26);
    let oxide=mix(vec3f(.94,.965,.995),vec3f(1.075,.94,.79),
        smoothstep(-.13,.34,scar.y+.31*chip.x+.41*fold.x));
    rock.color*=gain*oxide*(1.-.067*wet);
    rock.color*=mix(vec3f(1.),vec3f(.85,.73,.60),mantle*(1.-moss));
    if cover>.01 {
        var growth=scarp_layer(11u,p,chart,base,ray,pixel,0.);
        growth.color*=mix(vec3f(1.13,1.05,.95),vec3f(.89,1.095,.84),wet)*(.99+.24*basin.y+.19*chip.x);
        growth.gloss*=.81+.22*wet;
        rock=blend_soil(rock,growth,cover);
    }

    amount*=1.-(.085+.44*smoothstep(-.15,.36,fold.x+scar.y-.31*chip.y))*(1.-earth);
    amount*=1.-.45*earth*mantle*(1.-.71*moss);
    let tone=rock.color*(1.-.23*seam);
    let slope=rock.slope-fissure*(.60-.32*mantle);
    let mapped=normalize(base+(slope-base*dot(slope,base))*(.96+.12*ledge));
    let normal=normalize(mix(current.normal,select(base,mapped,USE_NORMALS),amount));
    let ao=clamp(pow(input.ao,1./2.2),.12,1.)*rock.ao*(1.-.24*seam);
    return Rock(mix(current.color,tone,amount),normal,mix(current.ao,ao,amount),
                mix(current.gloss,rock.gloss+.028*wet,amount));
}
