enable wgpu_binding_array;
//!use helio_prelude
//!use texture_demand
//!use scene_texture_table
//!use frame_media
//!use particle_types
//!use portal_chain
//!use portal_shows

// The sorted sprites over the lit scene, premultiplied: a sprite that only
// adds light and one that covers what is behind it blend in the one order.

@group(0) @binding(0) var<storage, read> cameras: array<Camera>;
@group(0) @binding(1) var<storage, read> sprites: array<ParticleSprite>;
@group(0) @binding(2) var<storage, read> order: array<u32>;
@group(0) @binding(3) var sheet: texture_2d<f32>;
@group(0) @binding(4) var sheet_sampler: sampler;
@group(0) @binding(5) var scene_depth: texture_depth_2d;
@group(0) @binding(6) var medium: texture_3d<f32>;
@group(0) @binding(7) var medium_sampler: sampler;
// `helio_frame_api::media`'s parameters: the far distance in the second row's y.
@group(0) @binding(8) var<uniform> medium_parameters: array<vec4<f32>, 2>;
// The portals some sprites are seen through (`portal_shows`).
@group(0) @binding(9) var<storage, read> portal_chains: array<GpuPortalChain>;
@group(0) @binding(10) var<storage, read> portal_stages: array<GpuPortalStage>;
@group(0) @binding(11) var portal_mask: texture_2d<u32>;
//!declare scene_texture_table(1, 0)
//!declare texture_demand(1, 0)

// How many times as far along the view as `clearance` reaches a surface can be
// and still fade a sprite.
const CLEARANCE_SLANT: f32 = 4.0;

struct VOut {
    @builtin(position) clip: vec4<f32>,
    // -1 to 1 across the sprite, x right, y up.
    @location(0) at: vec2<f32>,
    @location(1) position: vec3<f32>,
    @location(2) @interpolate(flat) sprite: u32,
    // The sprite's right and up in the world.
    @location(3) @interpolate(flat) right: vec3<f32>,
    @location(4) @interpolate(flat) up: vec3<f32>,
    // Metres from the eye along the view.
    @location(5) depth: f32,
}

@vertex
fn vs_main(@builtin(vertex_index) corner: u32, @builtin(instance_index) instance: u32) -> VOut {
    let index = order[instance];
    let s = sprites[index];
    helio_view = s.view;
    let view = cameras[helio_view].view;
    var right = vec3<f32>(view[0].x, view[1].x, view[2].x);
    var up = vec3<f32>(view[0].y, view[1].y, view[2].y);
    if s.axis != 0u {
        // Along its way, turned about it to the eye.
        let axis = oct_unpack(s.axis);
        let across = cross(axis, cameras[helio_view].position_near.xyz - s.position);
        let l = length(across);
        if l > 1e-6 {
            up = axis;
            right = across / l;
        }
    } else {
        let c = cos(s.rotation);
        let d = sin(s.rotation);
        let r = right * c + up * d;
        up = up * c - right * d;
        right = r;
    }
    let corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(-1.0, 1.0),
        vec2<f32>(-1.0, 1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
    );
    let at = corners[corner];
    let half_size = unpack2x16float(s.half_size);
    var out: VOut;
    out.position = s.position + right * (at.x * half_size.x) + up * (at.y * half_size.y);
    out.clip = cameras[helio_view].view_proj * vec4<f32>(out.position, 1.0);
    out.at = at;
    out.depth = out.clip.w;
    out.sprite = index;
    out.right = right;
    out.up = up;
    return out;
}

// An image, or the built-in sheet, at `uv`.
fn frame_at(image: u32, uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> vec4<f32> {
    if image == NO_TEXTURE {
        return vec4<f32>(1.0, 1.0, 1.0, textureSampleGrad(sheet, sheet_sampler, uv, dx, dy).r);
    }
    return scene_texture_sample_grad(image, uv, dx, dy);
}

// The two frames of the sprite's sheet at this point, blended.
fn picture(s: ParticleSprite, at: vec2<f32>) -> vec4<f32> {
    let grid = vec2<u32>(s.sheet & 0xffu, (s.sheet >> 8u) & 0xffu);
    let cell = 1.0 / vec2<f32>(max(grid, vec2<u32>(1u)));
    let uv = helio_ndc_to_uv(at) * cell;
    let dx = dpdx(uv);
    let dy = dpdy(uv);
    let first = s.frames & 0xffffu;
    let second = s.frames >> 16u;
    let share = f32((s.sheet >> 16u) & 0xffu) / 255.0;
    let uv0 = uv + vec2<f32>(vec2<u32>(first % max(grid.x, 1u), first / max(grid.x, 1u))) * cell;
    let uv1 = uv + vec2<f32>(vec2<u32>(second % max(grid.x, 1u), second / max(grid.x, 1u))) * cell;
    let now = frame_at(s.texture, uv0, dx, dy);
    if first == second || share <= 0.0 { return now; }
    return mix(now, frame_at(s.texture, uv1, dx, dy), share);
}

// The scene's light on the sprite at `at`, as a ball filling it would take it.
fn shade(s: ParticleSprite, in: VOut) -> vec3<f32> {
    let rg = unpack2x16float(s.light_rg);
    let ba = unpack2x16float(s.light_ba);
    let mean = vec3<f32>(rg, ba.x);
    if s.light_axis == 0u { return mean; }
    let toward_eye = normalize(cameras[helio_view].position_near.xyz - s.position);
    let rim = min(length(in.at), 1.0);
    let n = normalize(in.right * in.at.x + in.up * in.at.y + toward_eye * sqrt(1.0 - rim * rim) + toward_eye * 1e-3);
    // Between a surface, which turns away from its light to black (two bands:
    // twice the direction's share, Ramamoorthi and Hanrahan 2001), and a thin
    // medium, which scatters it alike everywhere: a puff lets light through.
    return mean * (1.0 + ba.y * dot(n, oct_unpack(s.light_axis)));
}

// `radiance` at `p`, `alpha` of the scene behind it hidden, seen through the
// medium in front of it (as `transparent`'s `apply_medium`: what the medium
// scatters in front is in the scene colour already, so only the part this
// hides is put back).
// Through a portal the medium ends at its opening.
fn through_medium(radiance: vec3<f32>, alpha: f32, p: vec3<f32>, pixel: vec2<i32>, sprite_depth: f32) -> vec3<f32> {
    let far = medium_parameters[1].y;
    let depth = portal_media_depth(helio_view, pixel, sprite_depth);
    if far <= MEDIA_NEAR || depth <= MEDIA_NEAR { return radiance; }
    let clip = cameras[helio_view].view_proj * vec4<f32>(p, 1.0);
    let uv = helio_ndc_to_uv(clip.xy / clip.w - cameras[helio_view].jitter_frame.xy);
    let slice = media_grid_w(depth, far, textureDimensions(medium).z);
    let fog = textureSampleLevel(medium, medium_sampler, vec3<f32>(uv, slice), 0.0);
    return media_seen(radiance, vec4<f32>(0.0, 0.0, 0.0, fog.a)) + max(fog.rgb, vec3<f32>(0.0)) * alpha;
}

// The scene's reciprocal view depth at a pixel: over a flat surface it changes
// evenly across the screen.
fn scene_inverse_depth(pixel: vec2<i32>) -> f32 {
    return 1.0 / helio_view_depth(cameras[helio_view].proj, textureLoad(scene_depth, pixel, 0));
}

// The change to the nearer in depth of two neighbours: across an edge the other
// is another surface.
fn slope(before: f32, here: f32, after: f32) -> f32 {
    let a = here - before;
    let b = after - here;
    return select(b, a, abs(a) < abs(b));
}

// How far a point `depth` metres into the view at `pixel` is from the surface
// the scene shows there, up to about `reach`. Measured to the surface's plane,
// not along the view: a sprite standing on ground seen at a low angle would
// otherwise go from hidden to whole within a few pixels, in a hard line.
fn clearance(pixel: vec2<f32>, depth: f32, reach: f32) -> f32 {
    let size = vec2<f32>(textureDimensions(scene_depth));
    // Its neighbours are in the frame too.
    let at = vec2<i32>(clamp(pixel, vec2<f32>(1.0), size - 2.0));
    let here = scene_inverse_depth(at);
    let along = 1.0 / here - depth;
    if along <= 0.0 || along >= reach * CLEARANCE_SLANT { return along; }
    // The ray through the pixel is (ray, 1) times its depth; a plane is where
    // dot(plane, (ray, 1)) is the reciprocal depth.
    let proj = cameras[helio_view].proj;
    let scale = vec2<f32>(proj[0].x, proj[1].y);
    let ray = (helio_uv_to_ndc(pixel / size) + vec2<f32>(proj[2].x, proj[2].y)) / scale;
    let slopes = vec2<f32>(
        slope(scene_inverse_depth(at - vec2<i32>(1, 0)), here, scene_inverse_depth(at + vec2<i32>(1, 0))),
        slope(scene_inverse_depth(at - vec2<i32>(0, 1)), here, scene_inverse_depth(at + vec2<i32>(0, 1))),
    ) * vec2<f32>(0.5, -0.5) * size * scale;
    let plane = vec3<f32>(slopes, here - dot(slopes, ray));
    let across = (1.0 - depth * here) / length(plane);
    // The plane ends somewhere: what is well in front of it is clear of it.
    return max(across, along / CLEARANCE_SLANT);
}

struct Fragment {
    // Premultiplied light as the scene colour holds it, and how much of the scene behind it hides.
    color: vec4<f32>,
    // Its opacity before `additive`.
    opacity: f32,
}

fn fragment(in: VOut) -> Fragment {
    let s = sprites[in.sprite];
    helio_view = s.view;
    let shows = portal_view_shows(s.view, in.position, vec2<i32>(in.clip.xy), in.clip.z);
    let texel = picture(s, in.at);
    let rg = unpack2x16float(s.color_rg);
    let ba = unpack2x16float(s.color_ba);
    let soft_lit = unpack2x16float(s.soft_lit);
    let depth = in.depth;
    var alpha = texel.a * ba.y;
    if soft_lit.x > 0.0 {
        // Toward the eye, so the view does not cut through it.
        alpha *= smoothstep(0.0, 1.0, (depth - cameras[helio_view].position_near.w) / soft_lit.x);
    }
    // The empty part of a picture (a fifth of a round one at least) costs
    // neither the rest of this nor a blend, and neither does what its view hides.
    if alpha <= 0.0 || !shows {
        discard;
        return Fragment(vec4<f32>(0.0), 0.0);
    }
    if soft_lit.x > 0.0 {
        alpha *= smoothstep(0.0, 1.0, clearance(in.clip.xy, depth, soft_lit.x) / soft_lit.x);
    }
    var radiance = vec3<f32>(rg, ba.x) * texel.rgb * alpha;
    if soft_lit.y > 0.0 {
        radiance *= mix(vec3<f32>(1.0), shade(s, in), soft_lit.y);
    }
    let covers = alpha * (1.0 - f32(s.sheet >> 24u) / 255.0);
    let light = through_medium(radiance, covers, in.position, vec2<i32>(in.clip.xy), depth);
    return Fragment(vec4<f32>(helio_scene_color(light, cameras[0].view_info.z), covers), alpha);
}

@fragment
fn fs_main(in: VOut) -> @location(0) vec4<f32> {
    return fragment(in).color;
}

struct Reactive {
    @location(0) color: vec4<f32>,
    // Sprites carry no motion of their own: the temporal resolve keeps that
    // much less of the pixel's past.
    @location(1) mask: f32,
}

@fragment
fn fs_reactive(in: VOut) -> Reactive {
    let f = fragment(in);
    return Reactive(f.color, f.opacity);
}

// The texture feedback pass's (`feedback.rs`): the images the sprites in view
// read, at the detail they read them.
@fragment
fn fs_feedback(in: VOut) {
    let s = sprites[in.sprite];
    let texel = picture(s, in.at);
    // Keeps the read: its note is what this pass is for.
    if texel.a < 0.0 { discard; }
}
