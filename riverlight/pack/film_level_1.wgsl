fn post(input: PostInput) -> vec4f {
    return textureSampleLevel(river_history,linear_sampler,input.uv,0.);
}
