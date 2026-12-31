// Rain and snow round the eye (`fall.rs`): each drop, flake and splash is where
// its number and the time say, and becomes a sprite among the particles'
// (`particle_shade.wgsl`, whose bindings and `add_sprite` this uses).

struct FallClass {
    // Metres it has fallen and drifted from where it would be, from the eye.
    gone: vec3<f32>,
    size: f32,
    // How it falls in still air, m/s.
    velocity: vec3<f32>,
    _pad: f32,
}

struct FallBox {
    side: f32,
    // Of the drops, and of the flakes.
    drops: u32,
    flakes: u32,
    // The first of its sprites.
    begins: u32,
    // Square metres that each of them hides.
    hides: vec2<f32>,
    _pad2: vec2<f32>,
}

struct FallFrame {
    up: vec3<f32>,
    // The surface of the liquid at the eye, m over it.
    liquid: f32,
    eye: vec3<f32>,
    exposure: f32,
    splash_eye: vec3<f32>,
    splash_on: f32,
    splash: u32,
    splashes: u32,
    sway: f32,
    // Drops that there can be; the flakes come after them.
    all: u32,
    height: f32,
    // The colour of the drops.
    tint_r: f32,
    tint_g: f32,
    tint_b: f32,
    boxes: array<FallBox, 3>,
    // The drops', then the flakes'.
    classes: array<FallClass, 16>,
}

@group(1) @binding(0) var<uniform> fall: FallFrame;
@group(1) @binding(1) var<uniform> fall_wind: FrameWind;
@group(1) @binding(2) var<uniform> fall_shelter: FrameShelter;
@group(1) @binding(3) var fall_shelter_map: texture_2d<f32>;

const CLASSES: u32 = 8u;
const BOXES: u32 = 3u;
const SPLASHED: f32 = 16.0;
// The part of a box's half, from its middle, where the next box begins to
// take over.
const HANDS_OVER: f32 = 0.7;
// The hard-edged blob of the built-in sheet, and how much of its square it
// fills: `1 - r³`.
const BLOB: u32 = 1u;
const BLOB_FILLS: f32 = 0.47;
// Nothing this near to the eye is drawn, m, and all of what is so far.
const NEAR_NONE: f32 = 0.25;
const NEAR_ALL: f32 = 0.9;
// More than so much one of them never hides.
const HIDES_MOST: f32 = 0.7;
// Less is not drawn.
const HIDES_LEAST: f32 = 0.004;
// How much more there is in the strongest gust, and less between: rain comes in
// sheets.
const CALM_HAS: f32 = 0.75;
const GUST_ADDS: f32 = 0.8;
// Metres under the first thing over it at which something still shows: the map
// has one height for a column.
const UNDER: f32 = 0.05;
// Metres that a flake sways.
const SWAY: f32 = 0.12;

fn fall_random(index: u32, salt: u32) -> vec3<f32> {
    return vec3<f32>(particle_random(index, salt), particle_random(index, salt + 1u), particle_random(index, salt + 2u));
}

// Metres that a pixel is wide so far into the view.
fn pixel_at(from_eye: vec3<f32>) -> f32 {
    let depth = max(dot(from_eye, normalize(cameras[0].forward_far.xyz)), 0.0);
    return 2.0 * depth / (cameras[0].proj[1].y * fall.height);
}

// Adds a sprite `width` by `along` (m) that hides `hides` square metres. It is
// a pixel wide at least, and hides less of each the wider it is.
fn add_falling(p: vec3<f32>, from_eye: vec3<f32>, axis: vec3<f32>, width: f32, along: f32, hides: f32, share: f32, tint: vec3<f32>) {
    let pixel = pixel_at(from_eye);
    let w = max(width, pixel);
    let l = max(along, w);
    let near = smoothstep(NEAR_NONE, NEAR_ALL, length(from_eye));
    let alpha = min(hides / (w * l * BLOB_FILLS), HIDES_MOST) * share * near;
    if alpha < HIDES_LEAST || !in_view(p, l * 0.5) { return; }
    var s: ParticleSprite;
    s.position = p;
    s.half_size = pack2x16float(vec2<f32>(w, l) * 0.5);
    s.axis = select(0u, oct_pack(axis), l > w * 1.05);
    s.color_rg = pack2x16float(tint.rg);
    s.color_ba = pack2x16float(vec2<f32>(tint.b, alpha));
    s.texture = NO_TEXTURE;
    s.frames = BLOB | (BLOB << 16u);
    s.sheet = 4u | (6u << 8u);
    // A clear drop shows what is all round it, and a flake is white: both are as
    // bright as the light from every side.
    s.soft_lit = pack2x16float(vec2<f32>(0.0, 1.0));
    add_sprite(s);
}

@compute @workgroup_size(64)
fn cs_fall(@builtin(global_invocation_id) id: vec3<u32>) {
    let is_flake = id.x >= fall.all;
    let at = id.x - select(0u, fall.all, is_flake);
    var which = 0u;
    while which + 1u < BOXES && at >= fall.boxes[which + 1u].begins { which++; }
    let around = fall.boxes[which];
    let index = at - around.begins;
    if index >= select(around.drops, around.flakes, is_flake) { return; }
    let class_of = fall.classes[index % CLASSES + select(0u, CLASSES, is_flake)];
    let seed = id.x + 1u;

    var from_eye = around.side * (fract(fall_random(seed, 1u) + class_of.gone / around.side) - 0.5);
    if is_flake {
        let turns = 3.0 + floor(fall_random(seed, 5u) * 5.0);
        from_eye += SWAY * sin(fall.sway * turns + 6.2831853 * fall_random(seed, 8u));
    }
    // One box ends as the next begins, so all of them together are even.
    let away = length(from_eye);
    var share = 1.0 - smoothstep(HANDS_OVER, 1.0, away / (0.5 * around.side));
    if which > 0u {
        share *= smoothstep(HANDS_OVER, 1.0, away / (0.5 * fall.boxes[which - 1u].side));
    }
    if share <= 0.0 || dot(from_eye, fall.up) < fall.liquid { return; }
    let p = cameras[0].position_near.xyz + from_eye;
    if shelter_over(fall_shelter, fall_shelter_map, p) > UNDER { return; }

    let air = wind_air(fall_wind, p);
    let streak = (class_of.velocity + air.velocity - fall.eye) * fall.exposure;
    let along = length(streak);
    share *= CALM_HAS + GUST_ADDS * air.gust;
    add_falling(p, from_eye, streak / max(along, 1e-6), class_of.size, class_of.size + along,
        select(around.hides.x, around.hides.y, is_flake), share,
        select(vec3<f32>(fall.tint_r, fall.tint_g, fall.tint_b), vec3<f32>(1.0), is_flake));
}

// A splash is a small crown where a drop came down: on the first thing in its
// column, or on the liquid.
@compute @workgroup_size(64)
fn cs_splash(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= fall.splashes || fall_shelter.known == 0.0 { return; }
    let on = fall.splash_on + particle_random(id.x, 11u);
    // Each begins at its own time, and somewhere else every time.
    let seed = helio_pcg(id.x * 7919u + fall.splash + select(0u, 1u, on >= 1.0));
    let age = fract(on);
    var from_eye = SPLASHED * (fract(fall_random(seed, 12u) - fall.splash_eye / SPLASHED) - 0.5);
    let eye = cameras[0].position_near.xyz;
    let place = shelter_place(fall_shelter, eye + from_eye);
    let column = vec2<i32>(floor(place.xy));
    if any(column < vec2<i32>(0)) || any(column >= vec2<i32>(SHELTER_SIDE)) { return; }
    // Heights over the eye.
    let above = dot(from_eye, fall.up);
    let ground = textureLoad(fall_shelter_map, column, 0).x - place.z + above;
    let lands = max(ground, fall.liquid);
    let across = from_eye - fall.up * above;
    let width = mix(0.008, 0.03, sqrt(age)) * (0.7 + 0.6 * particle_random(seed, 15u));
    let high = 0.045 * age * (1.0 - age) * 4.0 * (0.5 + particle_random(seed, 16u)) + 0.004;
    from_eye = across + fall.up * (lands + 0.5 * high);
    let share = (1.0 - smoothstep(HANDS_OVER, 1.0, length(across) / (0.5 * SPLASHED))) * (1.0 - age);
    if share <= 0.0 { return; }
    add_falling(eye + from_eye, from_eye, fall.up, width, max(high, width), 0.5 * width * high, share,
        vec3<f32>(fall.tint_r, fall.tint_g, fall.tint_b));
}
