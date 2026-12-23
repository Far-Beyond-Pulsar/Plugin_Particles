// How much of a light reaches a particle past the frame's meshes, by one ray
// (`//!use particle_light_reach` of a frame that draws no shadow maps, with
// `helio_mesh_api::RayOccluders` at group 1 and `//!use light_rays`).

// How much of `light` reaches mid-air at `p`, tinted by the glass crossed. The
// ray is as wide as the sprite, so a canopy's leaves stop their share of it.
// Which leaves do is each leaf's own draw (`cut_out_test`), the same every
// frame: nothing averages a particle's light over frames, so another draw
// would flicker.
fn reaches(light: GpuLight, arrival: LightIncidence, p: vec3<f32>, eye: vec3<f32>, width: f32) -> vec3<f32> {
    if !light_traces_shadows(light) { return vec3<f32>(1.0); }
    let ray = light_shadow_ray(light, arrival, p, width, scene_surface_offset(p, 0.0));
    let cull = mesh_ray_cull(ray);
    if ray.t_max <= 0.0 || cull.x == 0u { return vec3<f32>(1.0); }
    return mesh_ray_through(ray, 0u, cull).through;
}
