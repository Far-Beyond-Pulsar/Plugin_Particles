# Particles

Make smoke, fire, sparks and other effects from particles, and edit them in their own editor.

## Getting started

1. In **Files**, right-click, choose **New** and pick **Particle Effect**. Double-click it to edit.
2. Add a **Particle Emitter** component to an object and set its **Effect** to your file.

Four example effects are in `plugins/Particles/examples/`.

## What you need

Pulsar. The plugin comes with the engine and is on by default, so there is nothing to install. A project can turn it off in its `Pulsar.toml`:

```toml
[plugins]
"pulsar.particles" = false
```

## Effects

An effect is a `.particles` file: up to 8 emitters played together, in JSON. Set a **Particle Emitter** component's
**Effect** to one, or leave it empty to play the component's own fields as one emitter. Double-clicking a file opens the
effect editor (its emitters, every property with undo, shared editing); a saved file plays at once in every open level
that uses it. Four examples are in the plugin's folder (`plugins/Particles/examples/`, sources in `examples_assets/`).

| An emitter can | How |
|---|---|
| Spawn | a rate, timed bursts, both; a delay, a run's length, a number of runs; the component's `burst`, `restart` and its Emitting switch |
| Start from | a point, sphere, box, cone or ring, thrown outward or along a velocity |
| Move | acceleration (its Y is up from the ground the emitter is over, on a planet too), drag, turbulence (divergence-free noise, so smoke swirls without bunching), the level's wind with its gusts (the air that drag slows them to moves with it; `Wind` is how open the emitter is to it, 0 indoors), following its owner or not |
| Collide | with the scene's colliders whose **Affects Particles** is on: bounce, friction, life lost at each hit |
| Look | size and colour over life, an image (still, or a sheet of frames) or one of 24 built-in sprites, stretching along its motion, spinning |
| Take light | the scene's lights with their shadows, the sky and the GI probes; `Additive` for what glows |
| Fade | where it meets the scene (`Softness`), so no hard line shows |

Limits: particles meet box, sphere, capsule, cylinder and cone colliders, not triangle meshes or convex hulls (they are
not collision sources, Pulsar-Native's `.agents/COLLISION_SOURCES.md`); they cast no shadow; the whole scene shares the
pool of `project.particles` (`Max Particles`), and an emitter that finds it empty waits.

## Timelines

A sequence drives a `.particles` clip on the emitter its track is bound to (the plugin's `particles` driver of
`pulsar_timeline`), and a script does the same with `seek`, `stop_at` and `release_time`. A held emitter has no clock
of its own: its rate and timed bursts are a function of the time it is given, and each particle takes its randomness
from its number. Played forwards it spawns what is born in each step. Moved backwards or far ahead it is rebuilt in
one step: every particle still alive at that time is spawned and moved from its birth to now, in steps the project's
**Timeline Catch-Up** budget allows. The same time shows the same particles, so scrubbing and baking agree.

What a rebuild does not bring back: the particles scripts' `burst` asked for, the owner's earlier movement (the
rebuilt particles start where the emitter is now), and the exact paths through turbulence, wind and collisions, which
depend on the length of the steps. A clip that ends leaves its particles to die; scrubbing back past a clip's start
does not remove them.

## For developers

`pulsar.particles` ("Particles") is a plugin of
[Pulsar-Native](https://github.com/Far-Beyond-Pulsar/Pulsar-Native), the engine and editor that renders with
[Helio](https://github.com/Far-Beyond-Pulsar/Helio). Pulsar-Native vendors this repository as a git submodule
at `plugins/vendor/particles`.

### What it owns

Every object kind is a plugin. A plugin owns its SceneDB components (their
data and scriptable methods; the editor calls the same methods scripts do),
the contracts other kinds read (its `api` crate: graph keys, row ABIs, WGSL
snippets), the Helio feature that renders it (passes, scene derivations,
settings), its file formats and its editor UI. Helio knows no object kind,
and other kinds meet this one only through frame contracts, extension points,
draw phases and api crates.

| Crate | Path | What |
|---|---|---|
| `particles_component` | `component/` | The Particle Emitter component, one emitter as authored, effect files (`.particles`), and the rows derived from them |
| `particles_editor` | `editor/` | The editor of effect files: its document, panel and cook |
| `particles_plugin` | `.` | The plugin's root crate, the one place it registers everything it contributes (runtime registrations always, the editor's with `editor`); the example effects (`examples_assets/`) |
| `particles-examples` | `examples/` | The particles plugin's standalone host on Helio: the example effects side by side (`corona_demo`) |
| `helio-pass-corona` | `feature/` | The particles on the GPU: simulation, collision, light, sorting, the draw and the texture feedback (Corona). Also the rain and the snow of the weather round the camera (`fall.rs`) |

The root crate (`particles_plugin`, this directory's package) is the one place
the plugin registers what it contributes: its component classes, every
registration that names an origin (`pulsar_plugins::origin!()`) and the
descriptor. The other crates hold the code and register nothing but their
types' own attachments, so `src/runtime.rs` and `src/editor.rs` list everything
the plugin brings. The plugin's
integration tests (`tests/`) link the root, as a game does.

- **Runtime module** (what a game built for a project links): `particles_plugin`.
- **Editor module** (what the editor links in addition): `particles_plugin` with its
  `editor` feature (the effect editor).
- **Requires**: nothing. A project enables or disables the plugin in its
  `Pulsar.toml` (`[plugins]`); disabled, the kind is absent and the frame
  draws without it.
- **Reads other kinds through**: `helio-light-api` (the lights and their
  shadow maps), `helio-mesh-api` (the meshes' rays, which shadow the particles where the
  frame is ray traced and draws no shadow maps), `helio-gi-api` (the probes), `helio-mats` (images, texture
  feedback), and the frame's contracts: colliders (`helio_frame_api::collision`),
  sky, media. Each is optional: without lights, particles are drawn unlit.
- **Its standalone hosts also compose**: `helio-pass-gi` (gi); `helio-light-api, helio-light-host` (lights); `helio-mats` (materials); `helio-mesh-api, helio-mesh-host, helio-pass-forward-lit` (meshes); `helio-pass-sky` (sky) (demos
  draw a whole scene; the plugin itself does not depend on their passes).

### Render graph nodes

Every pass the plugin's feature adds to the default pipeline is a node of `.rendergraph` assets, registered from its feature (`registrar.node`, so only while the plugin is enabled) with generated pins, an `Enabled` parameter and the default placement below. A graph naming one while `pulsar.particles` is disabled fails validation with the plugin named. Test: `tests/graph_node.rs`; see Pulsar-Native's `.agents/RENDER_GRAPH.md` ("Plugin nodes").

| Node kind | Title | Default placement |
|---|---|---|
| `helio.pass.corona` | Particles | `Transparent` phase drawer, order 60 (over the transparent meshes and the water, before the temporal resolve) |
| `helio.pass.corona_feedback` | Feedback: Particle Textures | `Feedback` slot, order 60 |

### Building and testing

Like [Plugin_Physics](https://github.com/Far-Beyond-Pulsar/Plugin_Physics), this plugin's crates are members
of Pulsar-Native's workspace: their dependencies are `workspace = true`, and
Helio comes from Pulsar-Native's `crates/renderer/helio` submodule. It builds
only inside a Pulsar-Native checkout:

```bash
git clone --recursive https://github.com/Far-Beyond-Pulsar/Pulsar-Native
cd Pulsar-Native
cargo check -p particles_plugin -p particles_component -p particles_editor --features particles_plugin/editor -p particles-examples -p helio-pass-corona --tests
cargo test -p particles_plugin -p particles_component -p particles_editor -p helio-pass-corona
```

Suites that render real frames need a GPU; CI leaves them out by name
(Pulsar-Native's `.config/nextest.toml`, `ci` profile). This repository's CI
checks the plugin inside a Pulsar-Native checkout: rustfmt, clippy and the
`ci` profile's tests.

A change that spans this plugin and Pulsar-Native (or Helio) merges
dependency-first: merge here, re-pin `plugins/vendor/particles` in Pulsar-Native to
this repository's `main`, then merge the Pulsar-Native PR (Pulsar-Native's
`.agents/CRATES.md`, "Submodule pins").

### Architecture

- [Every object kind is a plugin](https://github.com/Far-Beyond-Pulsar/Helio/blob/main/docs/architecture/plugin-migration.md): the
  rule, what Helio is, the plugin table and the "As built" notes of each
  phase.
- [The layered rewrite](https://github.com/Far-Beyond-Pulsar/Helio/blob/main/docs/architecture/layered-rewrite.md): layers, buffer
  contracts, extension points and why the renderer has this shape.
- [The `helio-architecture` skill](https://github.com/Far-Beyond-Pulsar/Helio/blob/main/.agents/skills/helio-architecture/SKILL.md): required reading for any change
  here (see `AGENTS.md`).
- Pulsar-Native's `.agents/PLUGIN_SYSTEM.md` and `.agents/CRATES.md`: plugin
  descriptors, the installed set and the submodule pins.

History before 2026-11-02 (when the plugin moved into Pulsar-Native) is in
Helio's repository; this repository's history starts with that move
(`git subtree split` of `plugins/vendor/particles`).

### License

MPL-2.0, as the rest of Pulsar (`LICENSE`).
