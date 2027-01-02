//! The plugin's example effects side by side: fire, smoke, sparks and an
//! explosion that plays again every few seconds, behind them a fountain of a
//! quarter of a million particles.
//!
//! `CORONA_SCENE` picks another scene, for the render regression cases
//! (`regression/cases.toml`): `effects` without the fountain, `fountains:<n>`
//! that many fountains and nothing else, `inside_smoke` the camera among
//! nine smoke columns (large particles over the whole frame), `stress` 36 of the
//! effects in one heap that start and stop all the time. `HELIO_WINDOW_WIDTH` and
//! `HELIO_WINDOW_HEIGHT` set the window's size in pixels. Captured with
//! `HELIO_CAPTURE` it runs at a fixed step, the camera still.
//!
//! Controls:
//!   WASD        — fly
//!   Space/Shift — up/down
//!   Mouse       — look (click to grab)
//!   Escape      — release / quit

mod common;

use std::collections::HashSet;
use std::sync::Arc;

use glam::{EulerRot, Mat4, Quat, Vec3};
use helio::{Camera, Renderer, RendererBuilder, RendererConfig};
use helio_light_api::{GpuLight, LightType};
use particles_component::effect::ParticleEffect;
use particles_component::{ColorKey, ParticleEmitter, ParticleEmitterShape};
use winit::{
    application::ApplicationHandler,
    event::*,
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    window::{CursorGrabMode, Window, WindowId},
};

// ── constants ─────────────────────────────────────────────────────────────────

const LOOK_SENS: f32 = 0.002;
const FLY_SPEED: f32 = 5.0;
const DRAG: f32 = 8.0;
/// The explosion plays again after this many seconds of the frame clock.
const EXPLOSION_EVERY: f64 = 6.0;
/// Effects of [`Scene::Stress`].
const STRESSED: usize = 36;

// ── scenes ────────────────────────────────────────────────────────────────────

/// What `CORONA_SCENE` asks for.
#[derive(Clone, Copy, PartialEq)]
enum Scene {
    /// The example effects and a fountain behind them.
    All,
    /// The example effects.
    Effects,
    /// Fountains only, for the cost of many small particles.
    Fountains(u32),
    /// The camera in the smoke, for the cost of large ones.
    InsideSmoke,
    /// The example effects in one heap, each starting and stopping again and
    /// again, for what overlaps and changes all the time.
    Stress,
}

impl Scene {
    fn from_env() -> Self {
        let Ok(name) = std::env::var("CORONA_SCENE") else {
            return Self::All;
        };
        match name.split_once(':') {
            Some(("fountains", n)) => {
                Self::Fountains(n.parse().expect("CORONA_SCENE=fountains:<number>"))
            }
            None if name == "effects" => Self::Effects,
            None if name == "inside_smoke" => Self::InsideSmoke,
            None if name == "stress" => Self::Stress,
            _ => panic!("CORONA_SCENE: no scene `{name}`"),
        }
    }

    /// The camera's position and pitch.
    fn camera(self) -> (Vec3, f32) {
        match self {
            Self::All => (Vec3::new(0.0, 4.0, 12.0), -0.3),
            Self::Effects => (Vec3::new(0.0, 1.6, 9.0), -0.06),
            Self::Fountains(_) => (Vec3::new(0.0, 5.0, 14.0), -0.1),
            Self::InsideSmoke => (Vec3::new(0.0, 2.2, 1.2), 0.0),
            Self::Stress => (Vec3::new(0.0, 1.6, 7.0), -0.06),
        }
    }
}

/// A window side from the environment, in pixels.
fn pixels(name: &str) -> Option<u32> {
    std::env::var(name).ok()?.parse().ok()
}

// ── app ───────────────────────────────────────────────────────────────────────

struct App {
    state: Option<AppState>,
}

struct AppState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    capture: common::SurfaceCapture,
    device: Arc<wgpu::Device>,
    surface_format: wgpu::TextureFormat,
    renderer: Renderer,
    last_frame: std::time::Instant,
    // fly camera
    cam_pos: Vec3,
    yaw: f32,
    pitch: f32,
    velocity: Vec3,
    // input
    keys: HashSet<KeyCode>,
    cursor_grabbed: bool,
    mouse_delta: (f32, f32),
    // SceneDB owns the effects (and the floor and the sun spawned during
    // setup) for the lifetime of the app.
    scene_db: pulsar_scenedb::SceneDb,
    explosion: Option<pulsar_scenedb::Entity>,
    /// What [`Scene::Stress`] starts and stops, and the frames it has.
    stressed: Vec<pulsar_scenedb::Entity>,
    frames: u32,
    /// The frame clock when the explosion last started.
    exploded: f64,
}

impl App {
    fn new() -> Self {
        Self { state: None }
    }
}

/// An effect file the plugin ships.
fn shipped(text: &str) -> Vec<ParticleEmitter> {
    ParticleEffect::from_json(text)
        .expect("the plugin's example effects read")
        .emitters
}

/// Many small particles, for scale.
fn fountain() -> ParticleEmitter {
    ParticleEmitter {
        max_particles: helio_pass_corona::MAX_EMITTER_PARTICLES,
        rate: 80_000.0,
        lifetime: 3.0,
        lifetime_variation: 0.2,
        shape: ParticleEmitterShape::Cone,
        radius: 0.1,
        angle: 12.0,
        velocity: [0.0; 3],
        velocity_variation: [0.0; 3],
        outward: 13.0,
        outward_variation: 1.0,
        acceleration: [0.0, -9.81, 0.0],
        size: 0.03,
        color_over_life: vec![
            ColorKey {
                life: 0.0,
                color: [0.2, 0.6, 1.0, 0.8],
            },
            ColorKey {
                life: 1.0,
                color: [0.0, 0.9, 1.0, 0.0],
            },
        ],
        ..Default::default()
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }

        // A capture runs beside someone's work: its window leaves the focus alone.
        let attributes = Window::default_attributes()
            .with_title("Helio: particle effects")
            .with_active(std::env::var_os("HELIO_CAPTURE").is_none());
        let attributes = match (pixels("HELIO_WINDOW_WIDTH"), pixels("HELIO_WINDOW_HEIGHT")) {
            (Some(w), Some(h)) => attributes.with_inner_size(winit::dpi::PhysicalSize::new(w, h)),
            _ => attributes.with_inner_size(winit::dpi::LogicalSize::new(1600u32, 900u32)),
        };
        let window = Arc::new(event_loop.create_window(attributes).expect("create window"));
        let capture = common::SurfaceCapture::from_env();
        let scene = Scene::from_env();

        let size = window.inner_size();
        let mut graphics = pollster::block_on(helio::HelioGraphicsContext::new(
            window.clone(),
            size.width.max(1),
            size.height.max(1),
            helio::HelioGraphicsConfig {
                vr_support: true,
                surface_usage: capture.usage(),
                application_name: "Corona Demo".into(),
                ..Default::default()
            },
        ))
        .expect("Helio graphics context");
        let device = graphics.device.clone();
        let queue = graphics.queue.clone();
        let format = graphics.surface_config.format;
        let surface_format = format;

        let config = RendererConfig::new(size.width, size.height, surface_format);

        // SceneDB is the sole scene authority: a renderer cannot be built
        // without a GPU mirror handle. This demo cohort places nothing
        // through a shared, persistent `SceneDb` (see `v3_demo_common`'s
        // module docs), so its mirror is created fresh, used to spawn this
        // scene's content, and dropped once setup finishes -- there is
        // nothing here another system needs to keep querying later.
        let mut scene_db = common::new_scene_db_with_gpu_mirror(&device, &queue);
        let scene_db_handle = common::scene_db_handle(&scene_db);

        let mut renderer = RendererBuilder::new(config, scene_db_handle)
            .with_graph(common::preset())
            .build_with_graphics_context(&mut graphics)
            .expect("Helio renderer");
        capture.configure(&mut renderer);
        let surface = graphics.surface;

        // ── Sky + lighting ───────────────────────────────────────────────────
        common::spawn_sky(&mut scene_db.world, [0.08, 0.10, 0.20]);
        common::spawn_light(
            &mut scene_db.world,
            GpuLight {
                position_range: [0.0, 0.0, 0.0, f32::MAX],
                direction_outer: [-0.3, -1.0, -0.5, 0.0],
                color_intensity: [0.9, 0.85, 0.75, 3.0],
                // No dynamic shadow-caster selection on this path yet (see
                // `LightComponent`'s module doc) -- `u32::MAX` means "no
                // shadow", not "unassigned".
                shadow_index: u32::MAX,
                light_type: LightType::Directional as u32,
                inner_angle: 0.0,
                ..Default::default()
            },
        );
        // SceneDB owns the light data end to end from here: the row uploaded
        // to the "scene_lights" buffer on insert, above, and
        // `ForwardLitPass` resolves that buffer by key every frame on its
        // own -- no renderer call needed at all.
        renderer.set_feature_live(helio::AmbientLight {
            color: [0.08, 0.10, 0.18],
            intensity: 0.6,
        });
        renderer.set_clear_color([0.02, 0.03, 0.08, 1.0]);

        // ── Floor plane ─────────────────────────────────────────────────────
        let floor_mesh_id = common::spawn_mesh(
            &mut scene_db.world,
            common::plane_mesh([0.0, 0.0, 0.0], 30.0),
        );
        let floor_mat = common::spawn_material(
            &mut scene_db.world,
            common::make_material([0.06, 0.06, 0.08, 1.0], 0.8, 0.0, [0.0, 0.0, 0.0], 0.0),
        );
        let _floor_entity = common::spawn_object(
            &mut scene_db.world,
            floor_mesh_id,
            floor_mat,
            Mat4::from_translation(glam::Vec3::new(0.0, -0.5, 0.0)),
            43.0,
        )
        .expect("floor object placement");

        let world = &mut scene_db.world;
        let mut explosion = None;
        let mut stressed = Vec::new();
        match scene {
            Scene::All | Scene::Effects => {
                for (x, text) in [
                    (-6.0, include_str!("../examples_assets/Fire.particles")),
                    (-3.0, include_str!("../examples_assets/Smoke.particles")),
                    (0.0, include_str!("../examples_assets/Sparks.particles")),
                ] {
                    common::spawn_effect(world, [x, -0.45, 0.0], &shipped(text));
                }
                explosion = Some(common::spawn_effect(
                    world,
                    [6.0, 0.0, 0.0],
                    &shipped(include_str!("../examples_assets/Explosion.particles")),
                ));
                if scene == Scene::All {
                    common::spawn_effect(world, [0.0, -0.5, -12.0], &[fountain()]);
                }
            }
            Scene::Fountains(count) => {
                for i in 0..count {
                    // Rows of four, 6 m apart, away from the camera.
                    let across = (i % 4) as f32 - (count.min(4) - 1) as f32 * 0.5;
                    let at = [across * 6.0, -0.5, -6.0 * (i / 4) as f32];
                    common::spawn_effect(world, at, &[fountain()]);
                }
            }
            Scene::InsideSmoke => {
                let smoke = shipped(include_str!("../examples_assets/Smoke.particles"));
                for i in 0..9 {
                    let at = [(i % 3) as f32 - 1.0, -0.45, (i / 3) as f32 - 1.0];
                    common::spawn_effect(world, at, &smoke);
                }
            }
            Scene::Stress => {
                let effects = [
                    include_str!("../examples_assets/Fire.particles"),
                    include_str!("../examples_assets/Smoke.particles"),
                    include_str!("../examples_assets/Sparks.particles"),
                    include_str!("../examples_assets/Explosion.particles"),
                ]
                .map(shipped);
                for i in 0..STRESSED {
                    let at = [
                        (i % 6) as f32 * 0.5 - 1.25,
                        -0.45,
                        (i / 6) as f32 * 0.5 - 1.25,
                    ];
                    stressed.push(common::spawn_effect(world, at, &effects[i % 4]));
                }
            }
        }
        let (cam_pos, pitch) = scene.camera();

        self.state = Some(AppState {
            window,
            surface,
            capture,
            device,
            surface_format,
            renderer,
            last_frame: std::time::Instant::now(),
            cam_pos,
            yaw: 0.0,
            pitch,
            velocity: Vec3::ZERO,
            keys: HashSet::new(),
            cursor_grabbed: false,
            mouse_delta: (0.0, 0.0),
            scene_db,
            explosion,
            stressed,
            frames: 0,
            exploded: 0.0,
        });
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(state) = &mut self.state else { return };
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),

            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        state: ElementState::Pressed,
                        physical_key: PhysicalKey::Code(KeyCode::Escape),
                        ..
                    },
                ..
            } => {
                if state.cursor_grabbed {
                    state.cursor_grabbed = false;
                    state.window.set_cursor_visible(true);
                    let _ = state.window.set_cursor_grab(CursorGrabMode::None);
                } else {
                    event_loop.exit();
                }
            }

            WindowEvent::Resized(size) => {
                state.surface.configure(
                    &state.device,
                    &wgpu::SurfaceConfiguration {
                        usage: state.capture.usage(),
                        format: state.surface_format,
                        width: size.width,
                        height: size.height,
                        present_mode: wgpu::PresentMode::Fifo,
                        alpha_mode: wgpu::CompositeAlphaMode::Opaque,
                        view_formats: vec![],
                        desired_maximum_frame_latency: 2,
                        color_space: wgpu::SurfaceColorSpace::Auto,
                    },
                );
                state.renderer.set_render_size(size.width, size.height);
            }

            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        physical_key: PhysicalKey::Code(code),
                        state: key_state,
                        ..
                    },
                ..
            } => match key_state {
                ElementState::Pressed => {
                    state.keys.insert(code);
                }
                ElementState::Released => {
                    state.keys.remove(&code);
                }
            },

            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                if !state.cursor_grabbed {
                    let ok = state
                        .window
                        .set_cursor_grab(CursorGrabMode::Confined)
                        .or_else(|_| state.window.set_cursor_grab(CursorGrabMode::Locked))
                        .is_ok();
                    if ok {
                        state.cursor_grabbed = true;
                        state.window.set_cursor_visible(false);
                    }
                }
            }

            WindowEvent::RedrawRequested => {
                let now = std::time::Instant::now();
                let dt = now.duration_since(state.last_frame).as_secs_f32().min(0.05);
                state.last_frame = now;

                // Update fly camera
                let (dx, dy) = state.mouse_delta;
                state.mouse_delta = (0.0, 0.0);
                state.yaw -= dx * LOOK_SENS;
                state.pitch = (state.pitch - dy * LOOK_SENS).clamp(-1.5, 1.5);
                let orientation = Quat::from_euler(EulerRot::YXZ, state.yaw, state.pitch, 0.0);
                let forward = orientation * -Vec3::Z;
                let right = orientation * Vec3::X;
                let up = Vec3::Y;
                let mut accel = Vec3::ZERO;
                if state.keys.contains(&KeyCode::KeyW) {
                    accel += forward;
                }
                if state.keys.contains(&KeyCode::KeyS) {
                    accel -= forward;
                }
                if state.keys.contains(&KeyCode::KeyA) {
                    accel -= right;
                }
                if state.keys.contains(&KeyCode::KeyD) {
                    accel += right;
                }
                if state.keys.contains(&KeyCode::Space) {
                    accel += up;
                }
                if state.keys.contains(&KeyCode::ShiftLeft) {
                    accel -= up;
                }
                if accel.length_squared() > 0.0 {
                    accel = accel.normalize();
                }
                state.velocity += accel * FLY_SPEED * dt;
                state.velocity /= 1.0 + DRAG * dt;
                state.cam_pos += state.velocity * dt;

                let size = state.window.inner_size();
                let camera = Camera::perspective_look_at(
                    state.cam_pos,
                    state.cam_pos + orientation * -Vec3::Z,
                    orientation * Vec3::Y,
                    std::f32::consts::FRAC_PI_4,
                    size.width as f32 / size.height.max(1) as f32,
                    0.01,
                    200.0,
                );

                let clock = state.renderer.frame_clock();
                if let Some(explosion) = state.explosion {
                    if clock - state.exploded >= EXPLOSION_EVERY {
                        state.exploded = clock;
                        common::restart_effect(&mut state.scene_db.world, explosion);
                    }
                }

                state.frames += 1;
                for (i, &effect) in state.stressed.iter().enumerate() {
                    // Each at a pace of its own: some change every other frame.
                    let every = 2 + i as u32 % 11;
                    if state.frames % every == 0 {
                        let on = (state.frames / every).is_multiple_of(2);
                        common::play_effect(&mut state.scene_db.world, effect, on);
                    }
                }

                // ── Render ────────────────────────────────────────────────────

                // Upload this frame's SceneDB writes to the GPU mirror; without it they
                // are never visible to the renderer (Helio#266).
                common::flush_scene_db(&state.scene_db, state.renderer.queue());
                if let Err(e) =
                    state
                        .capture
                        .render_window_frame(&mut state.renderer, &camera, &state.surface)
                {
                    log::error!("Render error: {:?}", e);
                }
            }

            _ => {}
        }
    }

    fn device_event(&mut self, _: &ActiveEventLoop, _: DeviceId, event: DeviceEvent) {
        let Some(state) = &mut self.state else { return };
        if let DeviceEvent::MouseMotion { delta: (dx, dy) } = event {
            if state.cursor_grabbed {
                state.mouse_delta.0 += dx as f32;
                state.mouse_delta.1 += dy as f32;
            }
        }
    }

    fn about_to_wait(&mut self, _: &ActiveEventLoop) {
        if let Some(state) = &self.state {
            state.window.request_redraw();
        }
    }
}

fn main() {
    env_logger::Builder::from_default_env()
        .filter_level(log::LevelFilter::Info)
        .init();
    log::info!("=== Particle effects demo ===");
    log::info!("Fly around to see the full effect!");
    let event_loop = EventLoop::new().expect("event loop");
    let mut app = App::new();
    event_loop.run_app(&mut app).expect("event loop error");
}
