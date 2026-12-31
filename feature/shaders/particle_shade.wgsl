//!use helio_prelude
//!use particle_types
//!use portal_chain
//!use frame_wind
//!use frame_shelter
//!use particle_fall

// The live particles as sprites ready to draw: each one's size, colour and
// picture at its age, those the view does not see left out, with the key that
// sorts them back to front. Those a portal shows are sprites of their own, seen
// from its chain's camera (`cs_shade_through`), after the frame's.

struct Seen {
    count: atomic<u32>,
    // Of them, those with an image of the project's.
    textured_count: atomic<u32>,
    _pad0: u32,
    _pad1: u32,
    // `shade.rs`: the lighting dispatch, the sort's dispatch, the draw, the
    // texture feedback's draw.
    args: array<u32, 16>,
}

@group(0) @binding(0) var<storage, read> cameras: array<Camera>;
@group(0) @binding(1) var<storage, read> instances: array<ParticleInstance>;
@group(0) @binding(2) var<storage, read> effects: array<vec2<u32>>;
@group(0) @binding(3) var<storage, read> emitters: array<ParticleEmitter>;
@group(0) @binding(4) var<storage, read> links: array<Link>;
// `particle_sim.wgsl`'s `Pool`, its live count the second word.
@group(0) @binding(5) var<storage, read> pool_counts: array<u32>;
@group(0) @binding(6) var<storage, read> particles: array<Particle>;
@group(0) @binding(7) var<storage, read> live: array<u32>;
@group(0) @binding(8) var<storage, read_write> sprites: array<ParticleSprite>;
@group(0) @binding(9) var<storage, read_write> keys: array<u32>;
@group(0) @binding(10) var<storage, read_write> order: array<u32>;
@group(0) @binding(11) var<storage, read_write> seen: Seen;
// The sort's `(count, blocks)`.
@group(0) @binding(12) var<storage, read_write> sort_frame: vec2<u32>;
// The sprites with an image of the project's, in no order: all the texture
// feedback draws.
@group(0) @binding(13) var<storage, read_write> textured: array<u32>;

// What each live portal chain can show, and how many there are.
@group(0) @binding(14) var<storage, read> volumes: array<GpuPortalVolume>;
@group(0) @binding(15) var<uniform> chain_count: vec4<u32>;

const POOL_LIVE_WORD: u32 = 1u;
// `helio_core::radix_sort::RADIX_SORT_BLOCK`.
const SORT_BLOCK: u32 = 256u;

fn size_key(e: ParticleEmitter, i: u32) -> vec2<f32> {
    let pair = e.size_curve[i / 2u];
    return select(pair.xy, pair.zw, (i & 1u) == 1u);
}

// The size's factor at `life`, 0 at birth to 1 at the end.
fn size_at(e: ParticleEmitter, life: f32) -> f32 {
    var before = size_key(e, 0u);
    if life <= before.x { return before.y; }
    for (var i = 1u; i < min(e.size_keys, EMITTER_KEYS); i++) {
        let after = size_key(e, i);
        if life < after.x {
            return mix(before.y, after.y, (life - before.x) / max(after.x - before.x, 1e-6));
        }
        before = after;
    }
    return before.y;
}

fn color_at(e: ParticleEmitter, life: f32) -> vec4<f32> {
    var time = e.color_times[0].x;
    var color = e.colors[0];
    if life <= time { return color; }
    for (var i = 1u; i < min(e.color_keys, EMITTER_KEYS); i++) {
        let after = e.color_times[i / 4u][i % 4u];
        if life < after {
            return mix(color, e.colors[i], (life - time) / max(after - time, 1e-6));
        }
        time = after;
        color = e.colors[i];
    }
    return color;
}

// Whether a ball reaches into the view (its near plane and its four sides).
fn in_view(center: vec3<f32>, radius: f32) -> bool {
    let vp = cameras[helio_view].view_proj;
    let x = vec4<f32>(vp[0].x, vp[1].x, vp[2].x, vp[3].x);
    let y = vec4<f32>(vp[0].y, vp[1].y, vp[2].y, vp[3].y);
    let w = vec4<f32>(vp[0].w, vp[1].w, vp[2].w, vp[3].w);
    let p = vec4<f32>(center, 1.0);
    let sides = array<vec4<f32>, 4>(w + x, w - x, w + y, w - y);
    for (var i = 0u; i < 4u; i++) {
        if dot(sides[i], p) < -radius * length(sides[i].xyz) { return false; }
    }
    return dot(center - cameras[helio_view].position_near.xyz, normalize(cameras[helio_view].forward_far.xyz)) > -radius;
}

// Adds a sprite that is in view, while there is room for it.
fn add_sprite(s: ParticleSprite) {
    let slot = atomicAdd(&seen.count, 1u);
    if slot >= arrayLength(&sprites) { return; }
    sprites[slot] = s;
    if s.texture != NO_TEXTURE {
        textured[atomicAdd(&seen.textured_count, 1u)] = slot;
    }
    // Farthest first: positive floats order as their bits do.
    let depth = max(dot(s.position - cameras[helio_view].position_near.xyz, normalize(cameras[helio_view].forward_far.xyz)), 0.0);
    keys[slot] = 0xffffffffu - bitcast<u32>(depth);
    order[slot] = slot;
}

// The coordinate space that particle `index` of the live is in.
fn space_of(index: u32) -> u32 {
    return instances[links[particles[live[index]].owner].packed].space;
}

// Particle `index` of the live as a sprite; one without a size shows nothing.
fn shaded(index: u32) -> ParticleSprite {
    var s: ParticleSprite;
    let p = particles[live[index]];
    // Spawned by a jump past its own life: the next step frees it.
    if p.age >= p.lifetime { return s; }
    let instance = instances[links[p.owner].packed];
    let which = p.tag & (EFFECT_EMITTERS - 1u);
    let e = emitters[effects[p.owner].x + which];
    let life = clamp(p.age / max(p.lifetime, 1e-6), 0.0, 1.0);

    let width = e.size * instance.size_scale * max(1.0 + e.size_variation * particle_spread(p.seed, 20u), 0.0)
        * max(size_at(e, life), 0.0);
    let color = color_at(e, life) * instance.tint;
    let speed = length(p.velocity);
    let along = speed * e.stretch;
    let half_size = vec2<f32>(width, width + along) * 0.5;
    if instance.textures[which] == PENDING_TEXTURE { return s; }
    if width <= 0.0 || color.a <= 0.0 { return s; }

    // The picture: a sheet of its image's frames, or of the built-in sprites.
    var columns = clamp(e.flipbook_columns, 1u, 255u);
    var rows = clamp(e.flipbook_rows, 1u, 255u);
    let frames = clamp(e.frame_count, 1u, columns * rows);
    var time = select(life * f32(frames) , p.age * e.flipbook_rate, e.flipbook_rate > 0.0);
    if frames == 1u { time = 0.0; }
    if (e.flags & EMITTER_FLIPBOOK_RANDOM) != 0u {
        time += floor(particle_random(p.seed, 21u) * f32(frames));
    }
    let at = floor(time);
    var frame = u32(at) % frames;
    var next = (frame + 1u) % frames;
    if e.flipbook_rate <= 0.0 && (e.flags & EMITTER_FLIPBOOK_RANDOM) == 0u {
        // Once over its life: it ends on the last frame.
        frame = min(u32(at), frames - 1u);
        next = min(frame + 1u, frames - 1u);
    }

    s.position = p.position;
    s.rotation = e.rotation + e.rotation_variation * particle_spread(p.seed, 22u)
        + (e.spin + e.spin_variation * particle_spread(p.seed, 23u)) * p.age;
    s.half_size = pack2x16float(half_size);
    s.axis = 0u;
    if e.stretch > 0.0 && speed > 1e-4 {
        s.axis = oct_pack(p.velocity / speed);
    }
    let shown = color.rgb * e.brightness;
    s.color_rg = pack2x16float(shown.rg);
    s.color_ba = pack2x16float(vec2<f32>(shown.b, clamp(color.a, 0.0, 1.0)));
    s.texture = instance.textures[which];
    s.frames = ((e.first_frame + frame) & 0xffffu) | ((e.first_frame + next) << 16u);
    s.sheet = columns | (rows << 8u) | (u32(fract(time) * 255.0 + 0.5) << 16u)
        | (u32(clamp(e.additive, 0.0, 1.0) * 255.0 + 0.5) << 24u);
    s.soft_lit = pack2x16float(vec2<f32>(max(e.softness, 0.0), clamp(e.lighting, 0.0, 1.0)));
    return s;
}

// The live particles the frame's own view sees.
@compute @workgroup_size(64)
fn cs_shade(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= pool_counts[POOL_LIVE_WORD] { return; }
    if !helio_camera_sees_space(cameras[0], space_of(id.x)) { return; }
    let s = shaded(id.x);
    if s.half_size == 0u || !in_view(s.position, length(unpack2x16float(s.half_size))) { return; }
    add_sprite(s);
}

// Those the frame's portals show, each chain the particles of the space it leads to.
@compute @workgroup_size(64)
fn cs_shade_through(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= pool_counts[POOL_LIVE_WORD] { return; }
    var s = shaded(id.x);
    if s.half_size == 0u { return; }
    let space = space_of(id.x);
    let radius = length(unpack2x16float(s.half_size));
    for (var chain = 0u; chain < chain_count.x; chain++) {
        helio_view = chain + 1u;
        if !helio_camera_sees_space(cameras[helio_view], space) { continue; }
        if !portal_volume_holds_sphere(volumes[chain], s.position, radius) || !in_view(s.position, radius) { continue; }
        s.view = helio_view;
        add_sprite(s);
    }
}

@compute @workgroup_size(1)
fn cs_shade_begin() {
    atomicStore(&seen.count, 0u);
    atomicStore(&seen.textured_count, 0u);
}

@compute @workgroup_size(1)
fn cs_shade_args() {
    let count = min(atomicLoad(&seen.count), arrayLength(&sprites));
    atomicStore(&seen.count, count);
    let blocks = max((count + SORT_BLOCK - 1u) / SORT_BLOCK, 1u);
    sort_frame = vec2<u32>(count, blocks);
    seen.args = array<u32, 16>(
        (count + 63u) / 64u, 1u, 1u,
        // Nothing to order in one sprite or none.
        select(0u, blocks, count > 1u), 1u, 1u,
        6u, count, 0u, 0u,
        6u, atomicLoad(&seen.textured_count), 0u, 0u,
        0u, 0u,
    );
}
