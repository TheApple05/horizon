fn weather(input: WeatherInput) -> vec4f {
    if input.snow { return input.color; }
    let against = max(0.,dot(normalize(input.position),frame.light_direction));
    let glint = pow(against,12.) * (1.-frame.rain*.66);
    let light = mix(vec3f(1.,.55,.25)*input.light.x,vec3f(.56,.71,.91),input.light.y);
    return vec4f(input.color.rgb * (light + glint), input.color.a * (.64+.24*glint));
}
