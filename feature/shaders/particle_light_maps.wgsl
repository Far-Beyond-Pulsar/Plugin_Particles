// How much of a light reaches a particle past its shadow maps
// (`//!use particle_light_reach` of a frame that draws them, with
// `//!use shadow_atlas`, `//!use shadow_lookup` and
// `//!use shadow_visibility`).
@group(0) @binding(10) var<storage, read> shadow_matrices: array<LightMatrix>;
@group(0) @binding(11) var shadow_atlas: texture_depth_2d_array;
@group(0) @binding(12) var static_shadow_atlas: texture_depth_2d_array;
@group(0) @binding(13) var shadow_samp: sampler_comparison;

// How much of `light` reaches mid-air at `p`: its shadow maps once, a little
// toward the light (the texels and the floor neural fog's march takes too).
fn reaches(light: GpuLight, arrival: LightIncidence, p: vec3<f32>, eye: vec3<f32>, width: f32) -> vec3<f32> {
    // The stand-in: no shadow maps this frame.
    if textureDimensions(shadow_atlas).x <= 1u { return vec3<f32>(1.0); }
    let face = shadow_map_face(light, p, eye);
    if face >= arrayLength(&shadow_matrices) { return vec3<f32>(1.0); }
    let q = shadow_map_query_point(light, face, p, 1.5, 0.02);
    let proj = shadow_project(shadow_matrices[face].mat, q);
    if !proj.valid { return vec3<f32>(1.0); }
    return vec3<f32>(shadow_map_lit(shadow_atlas, static_shadow_atlas, shadow_samp, proj.uv, face, proj.depth));
}
