// The particles' shared rows (`helio_pass_corona::PARTICLE_TYPES_SNIPPET`,
// `//!use particle_types`): what the simulation, the shading and the drawing
// read and write. The Rust side of the authored rows is `gpu_types.rs`.

// ── Authored rows ───────────────────────────────────────────────────────────

// Emitters one effect may hold (`PARTICLE_EFFECT_EMITTERS`).
const EFFECT_EMITTERS: u32 = 8u;
const EMITTER_BURSTS: u32 = 4u;
const EMITTER_KEYS: u32 = 8u;

// `ParticleInstance::flags` (`gpu_types::instance_flags`).
const INSTANCE_LIVE: u32 = 1u;
const INSTANCE_SPAWNING: u32 = 2u;
const INSTANCE_TIMED: u32 = 4u;

// `ParticleEmitter::flags` (`gpu_types::emitter_flags`).
const EMITTER_ORIENTED: u32 = 1u;
const EMITTER_FOLLOWS: u32 = 2u;
const EMITTER_COLLIDES: u32 = 4u;
const EMITTER_FLIPBOOK_RANDOM: u32 = 8u;

const SHAPE_POINT: u32 = 0u;
const SHAPE_SPHERE: u32 = 1u;
const SHAPE_BOX: u32 = 2u;
const SHAPE_CONE: u32 = 3u;
const SHAPE_RING: u32 = 4u;

// No image of its own: the built-in sprite sheet (`atlas.rs`).
const NO_TEXTURE: u32 = 0xffffffffu;
// An image of its own that is not there yet: nothing is drawn.
const PENDING_TEXTURE: u32 = 0xfffffffeu;

// One placed component (`gpu_types::ParticleInstanceRow`).
struct ParticleInstance {
    flags: u32,
    // Every particle scripts have asked bursts for (wrapping).
    burst_total: u32,
    // Changes when a script restarts the effect.
    restarts: u32,
    size_scale: f32,
    tint: vec4<f32>,
    // The scene texture handle of each emitter's image.
    textures: array<u32, 8>,
    // Away from the ground where it is (+Y in a level without planets).
    up: vec4<f32>,
    // Of a timed one: seconds since it started, and the time from which it
    // spawns nothing.
    play: vec4<f32>,
    // The owner's axes (unscaled), its position in the frame's space in `w`.
    axis_x: vec4<f32>,
    axis_y: vec4<f32>,
    axis_z: vec4<f32>,
    // The component's row and that row's generation: who this is, whichever
    // packed row it lands in.
    row: u32,
    generation: u32,
    hidden: u32,
    // The coordinate space of its owner (0: the world).
    space: u32,
}

// One emitter of an effect (`gpu_types::ParticleEmitterRow`).
struct ParticleEmitter {
    max_particles: u32,
    shape: u32,
    flags: u32,
    burst_count: u32,

    rate: f32,
    lifetime: f32,
    lifetime_variation: f32,
    // Of the particles a script's burst asks for, how many this emitter spawns.
    burst_scale: f32,

    // Sphere: radius in x. Box: half extents. Cone: base radius in x, half
    // angle (radians) in w. Ring: radius in x, thickness in y.
    shape_size: vec4<f32>,
    // World units per second as if the level's up were the component's own
    // (`ParticleInstance::up`), or the owner's space (`EMITTER_ORIENTED`); w the
    // speed away from the shape's centre (along a cone's side).
    velocity: vec4<f32>,
    // w the spread of that outward speed.
    velocity_variation: vec4<f32>,
    // w drag, per second.
    acceleration: vec4<f32>,

    size: f32,
    size_variation: f32,
    // Seconds of its velocity a sprite is stretched along.
    stretch: f32,
    // Metres in front of a surface over which it fades out; 0 is a hard edge.
    softness: f32,

    rotation: f32,
    rotation_variation: f32,
    spin: f32,
    spin_variation: f32,

    // 0 covers what is behind, 1 only adds light.
    additive: f32,
    brightness: f32,
    // How much of its colour is scene light on it, 0 (its own) to 1.
    lighting: f32,
    // Seconds before the emitter starts.
    delay: f32,

    turbulence: f32,
    // Metres of one swirl.
    turbulence_size: f32,
    turbulence_speed: f32,
    // Seconds the emitter spawns for; 0 never ends.
    duration: f32,

    collision_radius: f32,
    bounce: f32,
    friction: f32,
    // Share of its lifetime a particle loses on touching something.
    collision_loss: f32,

    flipbook_columns: u32,
    flipbook_rows: u32,
    // Frames a second; 0 plays the sheet once over the particle's life.
    flipbook_rate: f32,
    first_frame: u32,

    // Times it runs through `duration`; 0 forever.
    loops: u32,
    size_keys: u32,
    color_keys: u32,
    frame_count: u32,

    // How much of the frame's wind the air has that slows them.
    wind: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,

    // x seconds into the emitter's run, y particles, z their spread.
    bursts: array<vec4<f32>, 4>,
    // Pairs (share of life, value), two a vector.
    size_curve: array<vec4<f32>, 4>,
    color_times: array<vec4<f32>, 2>,
    colors: array<vec4<f32>, 8>,
}

// ── Pass-owned rows ─────────────────────────────────────────────────────────

struct Particle {
    // In the frame's space.
    position: vec3<f32>,
    age: f32,
    velocity: vec3<f32>,
    lifetime: f32,
    // The component's row, and its generation with the emitter's place in the
    // effect (`particle_tag`).
    owner: u32,
    tag: u32,
    seed: u32,
    _pad: u32,
}

fn particle_tag(generation: u32, emitter: u32) -> u32 {
    return (generation << 3u) | emitter;
}

// What the pass remembers of a component, by the component's row: it holds
// whatever packed row the component takes, and while it takes none.
struct Link {
    generation: u32,
    // The last simulation step it was placed in.
    stamp: u32,
    packed: u32,
    // The bursts it has fired, of `ParticleInstance::burst_total`.
    burst_seen: u32,
    // Where it was in that step.
    position: vec3<f32>,
    restarts: u32,
}

// What one emitter carries from step to step.
struct EmitterState {
    // The part of a particle its rate still owes.
    carry: f32,
    // Seconds since it started; below 0 while it waits out its delay.
    time: f32,
}

// One particle ready to draw.
struct ParticleSprite {
    position: vec3<f32>,
    rotation: f32,
    // Half extents (pack2x16float).
    half_size: u32,
    // Unit world axis a stretched sprite lies along (`oct_pack`); 0 faces the eye.
    axis: u32,
    // Linear colour and opacity, HDR (two pack2x16float).
    color_rg: u32,
    color_ba: u32,
    texture: u32,
    // Frames shown: this one, the next (16 bits each).
    frames: u32,
    // Columns, rows of the sheet (8 bits each), the blend between the frames
    // (unorm 8), additive (unorm 8).
    sheet: u32,
    // Softness in metres, lighting (pack2x16float).
    soft_lit: u32,
    // Scene light on it from every side together (rgb) and how much of it
    // comes from `light_axis` (a): two pack2x16float.
    light_rg: u32,
    light_ba: u32,
    light_axis: u32,
    // The view it is drawn in (`helio_view`): 0 the frame's own, else a portal
    // chain's (`helio_portal_api::PORTAL_VIEWS`).
    view: u32,
}

// ── Helpers ─────────────────────────────────────────────────────────────────

// A random number in [0, 1) for a particle: `salt` tells its uses apart.
fn particle_random(seed: u32, salt: u32) -> f32 {
    return f32(helio_pcg(seed + salt * 0x9e3779b9u) >> 8u) * (1.0 / 16777216.0);
}

// The same in [-1, 1).
fn particle_spread(seed: u32, salt: u32) -> f32 {
    return particle_random(seed, salt) * 2.0 - 1.0;
}

// A unit vector in 32 bits, never 0 (0 stands for none).
fn oct_pack(v: vec3<f32>) -> u32 {
    let n = v / max(abs(v.x) + abs(v.y) + abs(v.z), 1e-20);
    var p = n.xy;
    if n.z < 0.0 {
        p = (1.0 - abs(n.yx)) * select(vec2<f32>(-1.0), vec2<f32>(1.0), n.xy >= vec2<f32>(0.0));
    }
    let q = vec2<u32>(round((clamp(p, vec2<f32>(-1.0), vec2<f32>(1.0)) * 0.5 + 0.5) * 65534.0)) + 1u;
    return q.x | (q.y << 16u);
}

fn oct_unpack(bits: u32) -> vec3<f32> {
    let q = vec2<f32>(vec2<u32>(bits & 0xffffu, bits >> 16u) - 1u);
    let p = q / 65534.0 * 2.0 - 1.0;
    var v = vec3<f32>(p, 1.0 - abs(p.x) - abs(p.y));
    if v.z < 0.0 {
        v = vec3<f32>((1.0 - abs(p.yx)) * select(vec2<f32>(-1.0), vec2<f32>(1.0), p >= vec2<f32>(0.0)), v.z);
    }
    return normalize(v);
}
