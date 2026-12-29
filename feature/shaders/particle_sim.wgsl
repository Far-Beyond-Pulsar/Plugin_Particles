//!use helio_prelude
//!use particle_types
//!use frame_collision
//!use frame_wind

// The particles' simulation, one step a frame, all on the GPU. Every emitter
// shares one pool of particles: a list of the free ones and a list of the
// live ones, so a step costs what is alive and nothing is divided up front.
//
//   cs_begin     what the last step left alive becomes this step's work
//   cs_link      each placed component finds what it carries over
//   cs_near      each one whose particles collide lists the colliders in reach
//   cs_simulate  live particles age, move, collide, or return to the free list
//   cs_plan      each emitter decides how many it spawns and takes them
//   cs_args      the pool's counts, and the dispatches that follow them
//   cs_spawn     the new particles
//
// A component a timeline drives (`INSTANCE_TIMED`) has no clock of its own:
// its particles are a function of the time it is given. Each particle the rate
// or a timed burst gives has a number and a moment of birth, and takes its
// randomness from the number. A step forwards spawns those born in it; a jump
// (backwards, far forwards, shown again) empties the component and spawns, in
// that one step, every particle still alive at the new time, each moved from
// its birth to now.
//
// `cs_reset` empties the pool; `cs_adopt` runs once for a pass made while the
// scene was already playing (`CoronaPass::is_member`).

struct SimFrame {
    dt: f32,
    // This step's number, never 0 or 1: what `Link::stamp` counts in.
    step: u32,
    pool: u32,
    instances: u32,
    // How far the frame's origin moved since the particles last moved.
    origin_shift: vec3<f32>,
    time: f32,
    // Particle steps a jump's particles may take together.
    catch_up: u32,
}

// The pool's counts and the arguments written from them.
struct Pool {
    // Alive when the step began, and after it.
    live_before: u32,
    live: atomic<u32>,
    free: atomic<u32>,
    // Particles asked for this step; past the free ones nobody gets any.
    asked: atomic<u32>,
    jobs: atomic<u32>,
    // The free list's length and the live list's when spawning starts.
    spawn_free: u32,
    spawn_live: u32,
    _pad: u32,
    // `sim::Args`: the spawn dispatch, the live particles' dispatch.
    args: array<u32, 8>,
    // Alive by emitter (packed component, emitter).
    alive: array<atomic<u32>>,
}

// Up to 64 particles for one emitter: a workgroup of `cs_spawn`.
struct Job {
    // `job_slot`: the packed component and its emitter.
    slot: u32,
    // Of this step's spawned particles, the first.
    first: u32,
    count: u32,
    // Of the `of_` particles the emitter spawns this step, those before it.
    before: u32,
    of_: u32,
    // Of a timed component's: the first one's moment of birth on the emitter's
    // clock, the seconds to each next one, and the first one's number.
    born: f32,
    every: f32,
    number: u32,
}

// Colliders one component's particles meet at once (`sim::REACH_BYTES`).
const NEAR_COLLIDERS: u32 = 64u;
// Most steps towards a collider; what is left of the way past them is checked
// where it ends.
const COLLISION_STEPS: u32 = 24u;
// Where its colliding particles are is kept in 64ths of a metre from the
// component, far beyond any effect's size.
const REACH_UNIT: f32 = 64.0;
const REACH_LIMIT: f32 = 1.0e9;
const REACH_NONE: i32 = 0x7fffffff;

// Where the clock of an emitter with no runs stops, past any burst it plays:
// a time that grows for hours loses the length of a step.
const ENDLESS_CLOCK: f32 = 16384.0;

// A timed component whose time moved further than this in one step jumped.
const TIMED_STEP: f32 = 0.25;
// A time no component has: nothing of a timed component is shown yet.
const NEVER: f32 = -1.0e30;
// The longest step a jump's particles are moved by, and the most steps each
// takes.
const CATCH_UP_DT: f32 = 1.0 / 30.0;
const CATCH_UP_STEPS: u32 = 64u;
// The farthest back a jump looks for particles still alive.
const CATCH_UP_SPAN: f32 = 600.0;
// Most jobs one emitter gets in a step, and how many of its runs' bursts a
// jump goes back over.
const EMITTER_SPANS: u32 = 12u;
const BURST_RUNS: u32 = 8u;

// What a component's particles can touch: the ones that collide are kept in a
// box as they move, and the next step tests only the colliders reaching it.
struct Reach {
    lo: array<atomic<i32>, 3>,
    hi: array<atomic<i32>, 3>,
    // The fastest one.
    speed: atomic<i32>,
    count: u32,
    // This step's box.
    center: vec3<f32>,
    // 0: none collides.
    radius: f32,
    colliders: array<u32, 64>,
    // This step's clock for the component: how far it moves its particles,
    // and, of a timed one, its time now and before.
    dt: f32,
    now: f32,
    before: f32,
    // 1: a timed one jumped, and starts over in this step.
    jumped: u32,
}

@group(0) @binding(0) var<uniform> frame: SimFrame;
@group(0) @binding(1) var<storage, read> instances: array<ParticleInstance>;
@group(0) @binding(2) var<storage, read> effects: array<vec2<u32>>;
@group(0) @binding(3) var<storage, read> emitters: array<ParticleEmitter>;
@group(0) @binding(4) var<storage, read_write> links: array<Link>;
@group(0) @binding(5) var<storage, read> states_before: array<EmitterState>;
@group(0) @binding(6) var<storage, read_write> states: array<EmitterState>;
@group(0) @binding(7) var<storage, read_write> pool: Pool;
@group(0) @binding(8) var<storage, read_write> particles: array<Particle>;
@group(0) @binding(9) var<storage, read> live_before: array<u32>;
@group(0) @binding(10) var<storage, read_write> live: array<u32>;
@group(0) @binding(11) var<storage, read_write> free: array<u32>;
@group(0) @binding(12) var<storage, read_write> jobs: array<Job>;
@group(0) @binding(13) var<storage, read> colliders: array<PlacedCollider>;
@group(0) @binding(14) var<storage, read_write> reaches: array<Reach>;
@group(0) @binding(15) var<uniform> frame_wind: FrameWind;

// The dispatch of one 64-wide workgroup per 64 of `count`.
fn groups_of(count: u32) -> u32 {
    return (count + 63u) / 64u;
}

// The emitters of a component's effect: its first row, how many.
fn effect_of(row: u32) -> vec2<u32> {
    if row >= arrayLength(&effects) { return vec2<u32>(0u); }
    let range = effects[row];
    if range.x >= arrayLength(&emitters) { return vec2<u32>(0u); }
    return vec2<u32>(range.x, min(min(range.y, EFFECT_EMITTERS), arrayLength(&emitters) - range.x));
}

fn instance_position(i: ParticleInstance) -> vec3<f32> {
    return vec3<f32>(i.axis_x.w, i.axis_y.w, i.axis_z.w);
}

// `v` of the owner's space in the world's.
fn instance_turn(i: ParticleInstance, v: vec3<f32>) -> vec3<f32> {
    return i.axis_x.xyz * v.x + i.axis_y.xyz * v.y + i.axis_z.xyz * v.z;
}

// `v` where +Y is up in the world, where the component's own up is.
fn instance_stand(i: ParticleInstance, v: vec3<f32>) -> vec3<f32> {
    let up = i.up.xyz;
    // The least turn from +Y to it; upside down, half a turn about x.
    let axis = vec3<f32>(up.z, 0.0, -up.x);
    if up.y < -0.9999 { return vec3<f32>(v.x, -v.y, -v.z); }
    return v * up.y + cross(axis, v) + axis * (dot(axis, v) / (1.0 + up.y));
}

@compute @workgroup_size(64)
fn cs_reset(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x == 0u {
        pool.live_before = 0u;
        atomicStore(&pool.live, 0u);
        atomicStore(&pool.free, frame.pool);
        atomicStore(&pool.asked, 0u);
        atomicStore(&pool.jobs, 0u);
    }
    if id.x < frame.pool {
        free[id.x] = id.x;
    }
}

@compute @workgroup_size(64)
fn cs_adopt(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= frame.instances { return; }
    let instance = instances[id.x];
    if instance.flags == 0u || instance.row >= arrayLength(&links) { return; }
    links[instance.row] = Link(instance.generation, 0u, 0u, instance.burst_total, vec3<f32>(0.0), instance.restarts);
}

@compute @workgroup_size(1)
fn cs_begin() {
    pool.live_before = atomicLoad(&pool.live);
    atomicStore(&pool.live, 0u);
    atomicStore(&pool.asked, 0u);
    atomicStore(&pool.jobs, 0u);
}

@compute @workgroup_size(64)
fn cs_link(@builtin(global_invocation_id) id: vec3<u32>) {
    let packed = id.x;
    if packed >= frame.instances { return; }
    for (var e = 0u; e < EFFECT_EMITTERS; e++) {
        atomicStore(&pool.alive[packed * EFFECT_EMITTERS + e], 0u);
    }
    let instance = instances[packed];
    if instance.flags == 0u || instance.row >= arrayLength(&links) { return; }
    var link = links[instance.row];
    // Another component had this row before.
    if link.generation != instance.generation {
        link = Link(instance.generation, 0u, 0u, 0u, vec3<f32>(0.0), instance.restarts);
    }
    let placed_before = link.stamp + 1u == frame.step;
    let goes_on = placed_before && link.restarts == instance.restarts;
    let effect = effect_of(instance.row);
    var clock = StepClock(frame.dt, 0.0, 0.0, 0u);
    // What the states of a timed component keep: its time, and in `carry`
    // (below 0, which a free one's never is) the stop it had.
    var held = EmitterState(0.0, 0.0);
    if (instance.flags & INSTANCE_TIMED) != 0u {
        let now = instance.play.x;
        let stop_code = -1.0 - instance.play.y;
        var before = NEVER;
        var code = stop_code;
        if goes_on {
            let kept = states_before[link.packed * EFFECT_EMITTERS];
            if kept.carry < 0.0 {
                before = kept.time;
                code = kept.carry;
            }
        }
        // A stop moved to before the time shown takes particles with it, or
        // brings them back.
        let restopped = code != stop_code && min(instance.play.y, -1.0 - code) < before;
        let jumped = before <= NEVER || now < before || now - before > TIMED_STEP || restopped;
        clock = StepClock(select(now - before, 0.0, jumped), now, before, u32(jumped));
        // Hidden or still loading: what it showed is gone when it shows.
        held = EmitterState(stop_code, select(now, NEVER, instance.hidden != 0u || effect.y == 0u));
    }
    for (var e = 0u; e < EFFECT_EMITTERS; e++) {
        var state = EmitterState(0.0, 0.0);
        if (instance.flags & INSTANCE_TIMED) != 0u {
            state = held;
        } else {
            var goes = goes_on;
            if goes {
                state = states_before[link.packed * EFFECT_EMITTERS + e];
                // A timeline let it go: its own clock begins.
                goes = state.carry >= 0.0;
            }
            if !goes {
                state = EmitterState(0.0, 0.0);
                if e < effect.y {
                    state.time = -emitters[effect.x + e].delay;
                }
            }
        }
        states[packed * EFFECT_EMITTERS + e] = state;
    }
    if placed_before {
        link.position -= frame.origin_shift;
    }
    reaches[packed].dt = clock.dt;
    reaches[packed].now = clock.now;
    reaches[packed].before = clock.before;
    reaches[packed].jumped = clock.jumped;
    // What a jump spawns is born where the component is, and moves from there.
    let carried_on = placed_before && clock.jumped == 0u;
    reach_for(instance, link, packed, carried_on);
    if !carried_on {
        link.position = instance_position(instance);
    }
    link.stamp = frame.step;
    link.packed = packed;
    link.restarts = instance.restarts;
    links[instance.row] = link;
}

struct StepClock {
    dt: f32,
    now: f32,
    before: f32,
    jumped: u32,
}

// ── Reach ───────────────────────────────────────────────────────────────────

// Where the component at `packed` can have a particle meet something this
// step: where the last step left them and where new ones are born, and how far
// either gets in a step.
fn reach_for(instance: ParticleInstance, link: Link, packed: u32, placed_before: bool) {
    let effect = effect_of(instance.row);
    let here = instance_position(instance);
    let from_ = select(here, link.position, placed_before);
    var lo = min(here, from_);
    var hi = max(here, from_);
    var fastest = 0.0;
    if placed_before {
        let before = link.packed;
        if atomicLoad(&reaches[before].lo[0]) != REACH_NONE {
            let a = vec3<f32>(vec3<i32>(atomicLoad(&reaches[before].lo[0]), atomicLoad(&reaches[before].lo[1]),
                atomicLoad(&reaches[before].lo[2]))) / REACH_UNIT;
            let b = vec3<f32>(vec3<i32>(atomicLoad(&reaches[before].hi[0]), atomicLoad(&reaches[before].hi[1]),
                atomicLoad(&reaches[before].hi[2]))) / REACH_UNIT;
            // They may move with the owner.
            lo = min(lo, min(here, from_) + a);
            hi = max(hi, max(here, from_) + b);
            fastest = f32(atomicLoad(&reaches[before].speed)) / REACH_UNIT;
        }
    }
    var collides = false;
    var born = 0.0;
    var margin = 0.0;
    var push = 0.0;
    // How long a particle may move in this step.
    var span = reaches[packed].dt;
    for (var i = 0u; i < effect.y; i++) {
        let e = emitters[effect.x + i];
        if (e.flags & EMITTER_COLLIDES) == 0u { continue; }
        collides = true;
        if reaches[packed].jumped != 0u {
            span = max(span, longest_life(e));
        }
        born = max(born, length(e.shape_size.xyz));
        fastest = max(fastest, length(e.velocity.xyz) + length(e.velocity_variation.xyz)
            + abs(e.velocity.w) + abs(e.velocity_variation.w));
        margin = max(margin, collider_radius(e, instance.size_scale));
        // The swirl is at most twice and a half its root mean square.
        let wind = length(frame_wind.velocity) * (1.0 + frame_wind.gusts) * e.wind;
        push = max(push, length(e.acceleration.xyz) + e.turbulence * 2.5 + e.acceleration.w * wind);
    }
    lo = min(lo, min(here, from_) - born);
    hi = max(hi, max(here, from_) + born);
    let far = margin + (fastest + push * span) * span;
    reaches[packed].center = (lo + hi) * 0.5;
    reaches[packed].radius = select(0.0, length(hi - lo) * 0.5 + far, collides);
}

// Lists the colliders in reach of each component, and empties its box for
// where this step leaves its particles.
@compute @workgroup_size(64)
fn cs_near(@builtin(global_invocation_id) id: vec3<u32>) {
    let packed = id.x;
    if packed >= frame.instances { return; }
    for (var axis = 0u; axis < 3u; axis++) {
        atomicStore(&reaches[packed].lo[axis], REACH_NONE);
        atomicStore(&reaches[packed].hi[axis], -REACH_NONE);
    }
    atomicStore(&reaches[packed].speed, 0);
    let center = reaches[packed].center;
    let radius = reaches[packed].radius;
    var count = 0u;
    if instances[packed].flags != 0u && radius > 0.0 {
        for (var i = 0u; i < arrayLength(&colliders) && count < NEAR_COLLIDERS; i++) {
            let c = colliders[i];
            // The placed rows come first.
            if !collision_shape_known(c.kind) { break; }
            if placed_collider_sdf(c, center) > radius { continue; }
            reaches[packed].colliders[count] = i;
            count += 1u;
        }
    }
    reaches[packed].count = count;
}

// Notes where a particle that collides was left, for the next step's reach.
fn note_reach(packed: u32, instance: ParticleInstance, position: vec3<f32>, velocity: vec3<f32>) {
    let at = clamp((position - instance_position(instance)) * REACH_UNIT, vec3<f32>(-REACH_LIMIT), vec3<f32>(REACH_LIMIT));
    for (var axis = 0u; axis < 3u; axis++) {
        atomicMin(&reaches[packed].lo[axis], i32(floor(at[axis])));
        atomicMax(&reaches[packed].hi[axis], i32(ceil(at[axis])));
    }
    atomicMax(&reaches[packed].speed, i32(min(ceil(length(velocity) * REACH_UNIT), REACH_LIMIT)));
}

// ── Motion ──────────────────────────────────────────────────────────────────

// A swirling flow that gathers and thins particles out nowhere (an
// Arnold-Beltrami-Childress flow twice, the second smaller and faster), its
// root mean square 1.
fn swirl(p: vec3<f32>, t: f32) -> vec3<f32> {
    let a = p + vec3<f32>(t, t * 0.7, -t * 0.9);
    let b = p.yzx * 2.1 - vec3<f32>(t * 1.3, -t, t * 0.8);
    let first = sin(a.zxy) + cos(a.yzx);
    let second = sin(b.zxy) + cos(b.yzx);
    return first * 0.5 + second.zxy * 0.29;
}

struct Motion {
    position: vec3<f32>,
    velocity: vec3<f32>,
    touched: bool,
}

// The direction out of collider `c` at `p`: its distance's gradient, over a
// step a hundredth of the particle's reach into it.
fn out_of(c: PlacedCollider, p: vec3<f32>, h: f32) -> vec3<f32> {
    let k = vec2<f32>(1.0, -1.0);
    let g = k.xyy * placed_collider_sdf(c, p + k.xyy * h)
        + k.yyx * placed_collider_sdf(c, p + k.yyx * h)
        + k.yxy * placed_collider_sdf(c, p + k.yxy * h)
        + k.xxx * placed_collider_sdf(c, p + k.xxx * h);
    let l = length(g);
    return select(vec3<f32>(0.0, 1.0, 0.0), g / l, l > 1e-12);
}

// Keeps a particle that moved from `from_` out of the colliders. Each one is
// approached by the distance to it, so no speed crosses a wall, however thin.
fn collide(from_: vec3<f32>, moved: Motion, e: ParticleEmitter, radius: f32, packed: u32) -> Motion {
    var m = moved;
    for (var i = 0u; i < reaches[packed].count; i++) {
        let c = colliders[reaches[packed].colliders[i]];
        let way = m.position - from_;
        let far = length(way);
        var gap = placed_collider_sdf(c, from_) - radius;
        if gap > far { continue; }
        let touching = radius * 0.02;
        var at = from_;
        var went = 0.0;
        var n = vec3<f32>(0.0);
        var hit = false;
        for (var s = 0u; s < COLLISION_STEPS; s++) {
            if gap <= touching {
                n = out_of(c, at, max(radius * 0.01, 1e-4));
                if dot(way, n) < 0.0 {
                    hit = true;
                    break;
                }
                // Along it, or away.
                gap = radius * 0.5;
            }
            went += gap;
            if went >= far { break; }
            at = from_ + way * (went / far);
            gap = placed_collider_sdf(c, at) - radius;
        }
        if hit {
            // The rest of its way slides along the surface.
            let rest = way * (1.0 - went / far);
            m.position = at + rest - n * min(dot(rest, n), 0.0);
        }
        // One that moved into it, or where it slid to.
        let depth = radius - placed_collider_sdf(c, m.position);
        if depth > 0.0 {
            n = out_of(c, m.position, max(radius * 0.01, 1e-4));
            m.position += n * depth;
            hit = true;
        }
        if !hit { continue; }
        let surface = placed_collider_velocity(c, m.position);
        let relative = m.velocity - surface;
        let into = -dot(relative, n);
        if into <= 0.0 { continue; }
        m.touched = true;
        // The surface's grip takes speed along it in proportion to the push
        // against it, so it does not depend on the length of a step.
        let along = relative + n * into;
        let slide = length(along);
        let gripped = min(e.friction * into * (1.0 + e.bounce), slide);
        m.velocity = surface + n * into * e.bounce;
        if slide > 0.0 {
            m.velocity += along * (1.0 - gripped / slide);
        }
    }
    return m;
}

// A particle's radius against the colliders.
fn collider_radius(e: ParticleEmitter, size_scale: f32) -> f32 {
    return max(e.collision_radius * e.size * size_scale * 0.5, 1e-3);
}

// Moves `p`, of the component at `packed`, by `dt`, at `time` of the air's
// swirl.
fn step_particle(p: Particle, e: ParticleEmitter, dt: f32, time: f32, instance: ParticleInstance, packed: u32) -> Motion {
    var m = Motion(p.position, p.velocity, false);
    m.velocity += instance_stand(instance, e.acceleration.xyz) * dt;
    if e.turbulence > 0.0 {
        // The air's flow drags the particle along with it, over a second.
        m.velocity += swirl(p.position * (6.2831853 / max(e.turbulence_size, 1e-3)), time * e.turbulence_speed)
            * (e.turbulence * dt);
    }
    if e.acceleration.w > 0.0 {
        // The air slows it to its own speed.
        var air = vec3<f32>(0.0);
        if e.wind > 0.0 { air = wind_at(frame_wind, p.position) * e.wind; }
        m.velocity = air + (m.velocity - air) * exp(-e.acceleration.w * dt);
    }
    m.position += m.velocity * dt;
    if (e.flags & EMITTER_COLLIDES) != 0u {
        m = collide(p.position, m, e, collider_radius(e, instance.size_scale), packed);
        note_reach(packed, instance, m.position, m.velocity);
    }
    return m;
}

@compute @workgroup_size(64)
fn cs_simulate(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= pool.live_before { return; }
    let index = live_before[id.x];
    var p = particles[index];
    let emitter = p.tag & (EFFECT_EMITTERS - 1u);
    let link = links[p.owner];
    var lives = link.stamp == frame.step && particle_tag(link.generation, emitter) == p.tag;
    if lives {
        let instance = instances[link.packed];
        let effect = effect_of(p.owner);
        lives = instance.hidden == 0u && emitter < effect.y && reaches[link.packed].jumped == 0u;
        if lives {
            let dt = reaches[link.packed].dt;
            var time = frame.time;
            if (instance.flags & INSTANCE_TIMED) != 0u {
                time = reaches[link.packed].now;
            }
            let e = emitters[effect.x + emitter];
            p.position -= frame.origin_shift;
            if (e.flags & EMITTER_FOLLOWS) != 0u {
                p.position += instance_position(instance) - link.position;
            }
            let m = step_particle(p, e, dt, time, instance, link.packed);
            p.position = m.position;
            p.velocity = m.velocity;
            p.age += dt;
            if m.touched {
                p.age += p.lifetime * e.collision_loss;
            }
            lives = p.age < p.lifetime;
        }
    }
    if !lives {
        free[atomicAdd(&pool.free, 1u)] = index;
        return;
    }
    particles[index] = p;
    live[atomicAdd(&pool.live, 1u)] = index;
    atomicAdd(&pool.alive[link.packed * EFFECT_EMITTERS + emitter], 1u);
}

// ── Spawning ────────────────────────────────────────────────────────────────

// How many particles emitter `e` spawns in this step by itself (its rate and
// its timed bursts), its `state` moved on. A moment is in the step that starts
// at or before it and ends after it: the next step starts at exactly the time
// this one ends at, and both compare it in the time of its run.
fn own_spawns(e: ParticleEmitter, state: ptr<function, EmitterState>, seed: u32) -> f32 {
    let start = (*state).time;
    let end = start + frame.dt;
    let endless = e.duration <= 0.0 || e.loops == 0u;
    // The part of the step the emitter was running in.
    var from_ = max(start, 0.0);
    var to = max(end, 0.0);
    if !endless {
        let whole = e.duration * f32(e.loops);
        from_ = min(from_, whole);
        to = min(to, whole);
    }
    var run = 0.0;
    if e.duration > 0.0 {
        run = floor(from_ / e.duration);
    }
    // In the run the step starts in, or the one it reaches.
    let reached = select(1u, 2u, e.duration > 0.0);
    var wanted = 0.0;
    for (var b = 0u; b < min(e.burst_count, EMITTER_BURSTS); b++) {
        let burst = e.bursts[b];
        if e.duration > 0.0 && burst.x >= e.duration { continue; }
        for (var r = 0u; r < reached; r++) {
            let began = (run + f32(r)) * e.duration;
            if burst.x >= from_ - began && burst.x < to - began && (endless || run + f32(r) < f32(e.loops)) {
                wanted += max(burst.y + burst.z * particle_spread(seed, b * 2u + r), 0.0);
            }
        }
    }
    // An emitter that never ends keeps its clock small, so it stays exact.
    var clock = end;
    if endless && e.duration > 0.0 && end >= e.duration {
        clock = end - e.duration * floor(end / e.duration);
    } else if endless {
        clock = min(end, ENDLESS_CLOCK);
    }
    (*state).time = clock;
    return floor(wanted + 0.5) + e.rate * select(to - from_, frame.dt, endless && start >= 0.0);
}

// The longest a particle of `e` lives.
fn longest_life(e: ParticleEmitter) -> f32 {
    return min(max(e.lifetime + abs(e.lifetime_variation), 0.01), CATCH_UP_SPAN);
}

fn job_slot(packed: u32, emitter: u32) -> u32 {
    return packed * EFFECT_EMITTERS + emitter;
}

// What one emitter may still spawn in this step.
struct Wanted {
    packed: u32,
    emitter: u32,
    // Particles of its own limit, free ones of the pool, jobs.
    room: u32,
    available: u32,
    spans: u32,
}

// Gives jobs to `count` particles born from `born`, `every` apart, numbered
// from `number`.
fn spawn_span(w: ptr<function, Wanted>, count_: u32, born: f32, every: f32, number: u32) {
    let count = min(count_, (*w).room);
    if count == 0u || (*w).spans == 0u { return; }
    (*w).spans -= 1u;
    (*w).room -= count;
    let first = atomicAdd(&pool.asked, count);
    let granted = min(count, (*w).available - min(first, (*w).available));
    for (var before = 0u; before < granted; before += 64u) {
        let job = atomicAdd(&pool.jobs, 1u);
        if job >= arrayLength(&jobs) { break; }
        jobs[job] = Job(job_slot((*w).packed, (*w).emitter), first + before, min(granted - before, 64u),
            before, granted, born, every, number);
    }
}

// The rate's and the timed bursts' particles of a timed component's emitter
// born from `from_` until before `to` on its clock, the latest first when
// there is no room for all. `seed` tells the emitter apart.
fn timed_spawns(w: ptr<function, Wanted>, e: ParticleEmitter, from_: f32, to: f32, seed: u32) {
    var bursts = 0u;
    if e.burst_count > 0u {
        var run = 0u;
        var first_run = 0u;
        if e.duration > 0.0 {
            run = u32(max(to, 0.0) / e.duration);
            first_run = u32(max(from_, 0.0) / e.duration);
            if e.loops != 0u {
                run = min(run, e.loops - 1u);
            }
            first_run = max(first_run, run - min(run, BURST_RUNS - 1u));
        }
        for (var back = 0u; run >= first_run && back <= run - first_run; back++) {
            let r = run - back;
            for (var b = 0u; b < min(e.burst_count, EMITTER_BURSTS); b++) {
                let burst = e.bursts[b];
                if e.duration > 0.0 && burst.x >= e.duration { continue; }
                let born = f32(r) * e.duration + burst.x;
                if born < from_ || born >= to { continue; }
                // One job is left for the rate.
                if (*w).spans <= 1u { continue; }
                let number = helio_pcg(seed + r * EMITTER_BURSTS + b + 1u);
                let count = u32(max(burst.y + burst.z * particle_spread(number, 1u), 0.0) + 0.5);
                spawn_span(w, count, born, 0.0, number);
            }
        }
    }
    if e.rate > 0.0 {
        let first = u32(ceil(from_ * e.rate));
        let past = u32(ceil(to * e.rate));
        if past > first {
            let count = min(past - first, (*w).room);
            let oldest = past - count;
            spawn_span(w, count, f32(oldest) / e.rate, 1.0 / e.rate, oldest);
        }
    }
}

@compute @workgroup_size(64)
fn cs_plan(@builtin(global_invocation_id) id: vec3<u32>) {
    let packed = id.x;
    if packed >= frame.instances { return; }
    let instance = instances[packed];
    if instance.flags == 0u || instance.row >= arrayLength(&links) { return; }
    let asked = instance.burst_total - links[instance.row].burst_seen;
    links[instance.row].burst_seen = instance.burst_total;
    // Hidden: what scripts ask for is not kept for later, and time stands still.
    if instance.hidden != 0u { return; }
    let effect = effect_of(instance.row);
    let available = atomicLoad(&pool.free);
    let timed = (instance.flags & INSTANCE_TIMED) != 0u;
    for (var i = 0u; i < effect.y; i++) {
        let e = emitters[effect.x + i];
        let slot = packed * EFFECT_EMITTERS + i;
        let most = min(e.max_particles, frame.pool);
        var w = Wanted(packed, i, most - min(atomicLoad(&pool.alive[slot]), most), available, EMITTER_SPANS);
        var wanted = f32(asked) * e.burst_scale;
        if !timed {
            var state = states[slot];
            if (instance.flags & INSTANCE_SPAWNING) != 0u {
                wanted += state.carry + own_spawns(e, &state, helio_pcg(slot + helio_pcg(frame.step)));
            }
            state.carry = wanted - floor(wanted);
            states[slot] = state;
        }
        // Scripts' bursts of a timed one are born now, and are not part of
        // its time: a jump does not bring them back.
        let now = reaches[packed].now - e.delay;
        let count = u32(min(floor(wanted), 4294967040.0));
        spawn_span(&w, count, now, 0.0, helio_pcg(frame.step));
        if timed && (instance.flags & INSTANCE_SPAWNING) != 0u {
            var from_ = reaches[packed].before - e.delay;
            if reaches[packed].jumped != 0u {
                from_ = now - longest_life(e);
            }
            var end = min(now, instance.play.y - e.delay);
            if e.duration > 0.0 && e.loops != 0u {
                end = min(end, e.duration * f32(e.loops));
            }
            from_ = max(from_, 0.0);
            if end > from_ {
                timed_spawns(&w, e, from_, end, helio_pcg(instance.row * EFFECT_EMITTERS + i));
            }
        }
    }
}

@compute @workgroup_size(1)
fn cs_args() {
    let free_now = atomicLoad(&pool.free);
    let live_now = atomicLoad(&pool.live);
    let spawned = min(atomicLoad(&pool.asked), free_now);
    pool.spawn_free = free_now;
    pool.spawn_live = live_now;
    atomicStore(&pool.free, free_now - spawned);
    atomicStore(&pool.live, live_now + spawned);
    pool.args[0] = min(atomicLoad(&pool.jobs), arrayLength(&jobs));
    pool.args[1] = 1u;
    pool.args[2] = 1u;
    pool.args[3] = groups_of(live_now + spawned);
    pool.args[4] = 1u;
    pool.args[5] = 1u;
}

// A point in the shape and the direction out of it there.
struct Birth {
    offset: vec3<f32>,
    out: vec3<f32>,
}

fn direction_of(u: f32, v: f32) -> vec3<f32> {
    let z = u * 2.0 - 1.0;
    let r = sqrt(max(1.0 - z * z, 0.0));
    let a = v * 6.2831853;
    return vec3<f32>(r * cos(a), z, r * sin(a));
}

fn birth(e: ParticleEmitter, seed: u32) -> Birth {
    let a = particle_random(seed, 1u);
    let b = particle_random(seed, 2u);
    let c = particle_random(seed, 3u);
    let s = e.shape_size;
    let any_way = direction_of(a, b);
    switch e.shape {
        case SHAPE_SPHERE: {
            return Birth(any_way * s.x * pow(c, 1.0 / 3.0), any_way);
        }
        case SHAPE_BOX: {
            let q = vec3<f32>(a, b, c) * 2.0 - 1.0;
            return Birth(q * s.xyz, any_way);
        }
        case SHAPE_CONE: {
            // Even over the base; the side leans out by the share of it.
            let r = sqrt(c);
            let angle = b * 6.2831853;
            let ring = vec3<f32>(cos(angle), 0.0, sin(angle));
            let lean = r * s.w;
            return Birth(ring * s.x * r, ring * sin(lean) + vec3<f32>(0.0, cos(lean), 0.0));
        }
        case SHAPE_RING: {
            let angle = b * 6.2831853;
            let ring = vec3<f32>(cos(angle), 0.0, sin(angle));
            return Birth(ring * (s.x + s.y * (c - 0.5)) + vec3<f32>(0.0, s.y * (a - 0.5), 0.0), ring);
        }
        default: {
            return Birth(vec3<f32>(0.0), any_way);
        }
    }
}

// Moves a particle a jump spawns from its birth to `age`, in the steps the
// frame's budget leaves it. One that would have died by then is dead: nothing
// draws it, and the next step frees its slot.
fn catch_up(born: Particle, e: ParticleEmitter, age: f32, instance: ParticleInstance, packed: u32) -> Particle {
    var p = born;
    if age >= p.lifetime {
        p.age = p.lifetime;
        return p;
    }
    let most = clamp(frame.catch_up / max(atomicLoad(&pool.asked), 1u), 1u, CATCH_UP_STEPS);
    let steps = clamp(u32(ceil(age / CATCH_UP_DT)), 1u, most);
    let h = age / f32(steps);
    let from_ = reaches[packed].now - age;
    for (var s = 0u; s < steps && p.age < p.lifetime; s++) {
        let m = step_particle(p, e, h, from_ + h * f32(s + 1u), instance, packed);
        p.position = m.position;
        p.velocity = m.velocity;
        p.age += h;
        if m.touched {
            p.age += p.lifetime * e.collision_loss;
        }
    }
    p.age = min(p.age, p.lifetime);
    return p;
}

@compute @workgroup_size(64)
fn cs_spawn(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) lane: u32) {
    let job = jobs[group.x];
    if lane >= job.count { return; }
    let packed = job.slot / EFFECT_EMITTERS;
    let emitter = job.slot % EFFECT_EMITTERS;
    let instance = instances[packed];
    let effect = effect_of(instance.row);
    let e = emitters[effect.x + emitter];
    let taken = job.first + lane;
    let index = free[pool.spawn_free - 1u - taken];

    // Its number among the emitter's births of this step, not the slot it takes:
    // the slots come back in the order the GPU's threads free them.
    // A timed one's is the particle's number, whatever step spawns it.
    let timed = (instance.flags & INSTANCE_TIMED) != 0u;
    let who = helio_pcg(instance.row * EFFECT_EMITTERS + emitter);
    var seed = helio_pcg(job.before + lane + helio_pcg(frame.step + who));
    // Spread evenly over the step.
    var share = (f32(job.before + lane) + particle_random(seed, 4u)) / f32(job.of_);
    // Seconds from its birth to the end of this step.
    var age = frame.dt * (1.0 - share);
    if timed {
        let now = reaches[packed].now - e.delay;
        let born = job.born + job.every * f32(job.before + lane);
        seed = helio_pcg(job.number + job.before + lane + who);
        age = max(now - born, 0.0);
        share = 1.0;
        if reaches[packed].jumped == 0u && reaches[packed].dt > 0.0 {
            share = clamp(1.0 - age / reaches[packed].dt, 0.0, 1.0);
        }
    }
    var here = instance_position(instance);
    // Born along the owner's way, so a fast one leaves a line, not clumps. One
    // that follows keeps its place beside the owner for life, so it is born
    // where the owner is now.
    if (e.flags & EMITTER_FOLLOWS) == 0u {
        here = mix(links[instance.row].position, here, share);
    }

    let born = birth(e, seed);
    var velocity = e.velocity.xyz + e.velocity_variation.xyz
        * vec3<f32>(particle_spread(seed, 5u), particle_spread(seed, 6u), particle_spread(seed, 7u));
    velocity += born.out * (e.velocity.w + e.velocity_variation.w * particle_spread(seed, 8u));
    var offset = born.offset;
    if (e.flags & EMITTER_ORIENTED) != 0u {
        offset = instance_turn(instance, offset);
        velocity = instance_turn(instance, velocity);
    } else {
        offset = instance_stand(instance, offset);
        velocity = instance_stand(instance, velocity);
    }

    var p: Particle;
    p.position = here + offset;
    p.velocity = velocity;
    p.age = 0.0;
    p.lifetime = max(e.lifetime + e.lifetime_variation * particle_spread(seed, 9u), 0.01);
    p.owner = instance.row;
    p.tag = particle_tag(instance.generation, emitter);
    p.seed = seed;
    if timed && reaches[packed].jumped != 0u {
        p = catch_up(p, e, age, instance, packed);
    } else {
        // What is left of the step after its birth.
        var time = frame.time;
        if timed {
            time = reaches[packed].now;
        }
        let m = step_particle(p, e, age, time, instance, packed);
        p.position = m.position;
        p.velocity = m.velocity;
        p.age = min(age, p.lifetime * 0.999);
    }
    particles[index] = p;
    live[pool.spawn_live + taken] = index;
}

// The components' positions for the next step, once this one's particles are
// born along the way here.
@compute @workgroup_size(64)
fn cs_settle(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= frame.instances { return; }
    let instance = instances[id.x];
    if instance.flags == 0u || instance.row >= arrayLength(&links) { return; }
    links[instance.row].position = instance_position(instance);
}
