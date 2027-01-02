fn entity(input: EntityInput) -> Surface {
    let base = input.albedo * input.tint;
    let n = input.normal;
    let diffuse = max(0.,dot(n,frame.light_direction));
    let shade = visibility(input.position,n,input.light.y,false,false);
    let light = sky_light()*input.light.y*input.light.y*(.72+.28*n.y)
        + direct_light()*diffuse*shade + local_light(input.light.x) + input.colored_light;
    let rgb = base.rgb * select(light + .016, vec3f(1.), input.full_light);
    return Surface(vec4f(mix(rgb,input.overlay.rgb,input.overlay.a),base.a));
}
