//!use helio_prelude
//!use light_list
//!use light_zbins
//!use shadow_atlas
//!use shadow_lookup
//!use shadow_visibility
//!use particle_light_reach
//!use frame_sky
//!use sky_table
//!use surface_ambient
//!use gi_common
//!use gi_sample
//!use particle_types

// The scene's light on every sprite that asks for it: what reaches its centre
// from the lights over its pixel (each tested once for what stands before it,
// `reaches`: a particle has no surface to filter over) and from its surroundings (the GI
// probes, the sky where they do not reach). Kept as the light from all sides
// together and the side most of it comes from, which the drawing turns into a
// rounded shade across the sprite.

struct LightFrame {
    // rgb the environment's ambient without a sky.
    ambient: vec4<f32>,
    size: vec2<f32>,
    lights: u32,
    has_probes: u32,
}

struct SeenCount { count: u32, }

@group(0) @binding(0) var<storage, read> cameras: array<Camera>;
@group(0) @binding(1) var<uniform> frame: LightFrame;
@group(0) @binding(2) var<storage, read> seen: SeenCount;
@group(0) @binding(3) var<storage, read_write> sprites: array<ParticleSprite>;
@group(0) @binding(4) var<storage, read> lights: array<GpuLight>;
@group(0) @binding(5) var<storage, read> light_zbin_data: array<u32>;
@group(0) @binding(6) var<uniform> sky_frame: SkyFrame;
@group(0) @binding(7) var<uniform> sky_table: array<vec4<f32>, SKY_TABLE_VEC4S>;
@group(0) @binding(8) var<uniform> frame_gi: GiFrame;
@group(0) @binding(9) var<storage, read> gi_probes: array<u32>;

// Light as the first two bands of its directions: the mean over all of them,
// and its luminance weighed by where it comes from.
struct Field {
    mean: vec3<f32>,
    toward: vec3<f32>,
}

fn luminance(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// Light `index` added to `f`. A ball lit from one side turns a quarter of its
// surface's area to the light: the mean of the cosine over all directions.
fn add_light(f: ptr<function, Field>, index: u32, p: vec3<f32>, eye: vec3<f32>, width: f32) {
    if index >= min(frame.lights, arrayLength(&lights)) { return; }
    let light = lights[index];
    let arrival = light_arrival(light, p);
    var radiance = arrival.radiance;
    if all(radiance <= vec3<f32>(0.0)) { return; }
    if light.light_type == LIGHT_DIRECTIONAL && light_space(light) == 0u && sky_frame.planet.w > 0.5 {
        radiance *= sky_transmittance_towards(sky_frame, (p - eye) * 0.001, arrival.L);
    }
    // As the rest of what a portal shows: the sun's shadow covers only what is
    // round the frame's own eye, and no shadow is drawn in another space.
    if helio_view == 0u || (light.light_type != LIGHT_DIRECTIONAL && light_space(light) == 0u) {
        radiance *= reaches(light, arrival, p, eye, width);
    }
    radiance *= 0.25 / 3.14159265;
    (*f).mean += radiance;
    (*f).toward += arrival.L * luminance(radiance);
}

fn add_scene_lights(f: ptr<function, Field>, p: vec3<f32>, eye: vec3<f32>, width: f32) {
    let h = light_zbin_header();
    for (var i = 0u; i < min(h.dir_count, MAX_DIRECTIONAL_LIGHTS); i++) {
        add_light(f, light_zbin_dir_index(i), p, eye, width);
    }
    if helio_view != 0u {
        // Its pixel's lights are those of what stands before the portal.
        for (var i = 0u; i < h.remapped_count; i++) {
            add_light(f, light_zbin_remapped_light(h, i), p, eye, width);
        }
        return;
    }
    if h.local_count == 0u || h.num_tiles_x == 0u || h.words_per_tile == 0u { return; }
    let clip = cameras[helio_view].view_proj * vec4<f32>(p, 1.0);
    let depth = dot(p - eye, normalize(cameras[helio_view].forward_far.xyz));
    let range = light_zbin_range(light_zbin_of(h, depth));
    if range.x > range.y || range.x >= h.local_count { return; }
    let last = min(range.y, h.local_count - 1u);
    let pixel = clamp(helio_ndc_to_uv(clip.xy / max(clip.w, 1e-6)), vec2<f32>(0.0), vec2<f32>(1.0)) * frame.size;
    let tile = light_zbin_tile(h, pixel);
    for (var w = range.x >> 5u; w <= (last >> 5u); w++) {
        var mask = light_zbin_tile_word(h, tile, w, range.x, last);
        while mask != 0u {
            let bit = firstTrailingBit(mask);
            mask &= mask - 1u;
            add_light(f, light_zbin_sorted_light(h, w * 32u + bit), p, eye, width);
        }
    }
}

// The surroundings' light on a surface at `from_eye` facing `n`.
fn surroundings(from_eye: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    let sky = surface_ambient(from_eye, n, frame.ambient.rgb, true);
    if frame.has_probes == 0u { return sky; }
    // The probes stand round the frame's own eye.
    let from_frame = from_eye + (cameras[helio_view].position_near.xyz - cameras[0].position_near.xyz);
    let probes = gi_irradiance(from_frame, n);
    return mix(sky, probes.rgb, probes.a);
}

@compute @workgroup_size(64)
fn cs_light(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= seen.count { return; }
    let lit = unpack2x16float(sprites[id.x].soft_lit).y;
    if lit <= 0.0 { return; }
    helio_view = sprites[id.x].view;
    let p = sprites[id.x].position;
    let eye = cameras[helio_view].position_near.xyz;
    var f = Field(vec3<f32>(0.0), vec3<f32>(0.0));
    let half_size = unpack2x16float(sprites[id.x].half_size);
    add_scene_lights(&f, p, eye, 2.0 * max(half_size.x, half_size.y));
    // From above and from below: their mean, and the difference as a direction.
    let above = surroundings(p - eye, vec3<f32>(0.0, 1.0, 0.0));
    let below = surroundings(p - eye, vec3<f32>(0.0, -1.0, 0.0));
    f.mean += (above + below) * 0.5;
    f.toward.y += (luminance(above) - luminance(below)) * 0.25;

    let total = luminance(f.mean);
    let side = length(f.toward);
    sprites[id.x].light_rg = pack2x16float(f.mean.rg);
    sprites[id.x].light_ba = pack2x16float(vec2<f32>(f.mean.b, clamp(side / max(total, 1e-9), 0.0, 1.0)));
    sprites[id.x].light_axis = select(0u, oct_pack(f.toward / max(side, 1e-20)), side > 1e-9);
}
