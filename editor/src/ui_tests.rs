//! Headless UI tests: the effect editor under GPUI's test context.

use std::path::PathBuf;

use gpui::{AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use particles_component::emitter::{ParticleEmitter, ParticleEmitterShape, SizeKey};
use pulsar_reflection::EngineClass as _;

use crate::document::ListAction;
use crate::panel::ParticleEffectEditor;

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..2 {
        cx.update(|window, cx| window.draw(cx).clear());
        cx.run_until_parked();
    }
}

fn open(
    cx: &mut TestAppContext,
    path: PathBuf,
) -> (Entity<ParticleEffectEditor>, &mut VisualTestContext) {
    cx.update(|cx| {
        ui::init(cx);
        ui::themes::init(cx);
    });
    let mut editor = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| ParticleEffectEditor::new(path, None, window, cx));
        editor = Some(view.clone());
        ui::Root::new(view.into(), window, cx)
    });
    cx.simulate_resize(size(px(900.0), px(3000.0)));
    draw(cx);
    (editor.unwrap(), cx)
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not on screen"));
    cx.simulate_click(bounds.center(), Modifiers::default());
    draw(cx);
}

fn property(name: &str) -> usize {
    ParticleEmitter::default()
        .get_properties()
        .iter()
        .position(|property| property.name == name)
        .unwrap_or_else(|| panic!("an emitter has no property {name}"))
}

/// Every property of an emitter has an editor: what a file can hold, the
/// panel can edit.
#[test]
fn every_property_has_an_editor() {
    for property in ParticleEmitter::default().get_properties() {
        assert!(
            ui_common::PROPERTY_EDITOR_REGISTRY
                .get(property.type_info.type_id)
                .is_some(),
            "{} has no editor",
            property.name
        );
    }
}

#[gpui::test]
fn an_effect_is_edited_undone_and_saved(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fire.particles");
    engine_fs::virtual_fs::write_file(
        &path,
        br#"{ "emitters": [{ "name": "Flames" }, { "name": "Smoke" }] }"#,
    )
    .unwrap();
    let (editor, cx) = open(cx, path.clone());

    click(cx, "emitter-1");
    assert_eq!(editor.read_with(cx, |editor, _| editor.chosen()), 1);

    // What an emitter's shape and lists show is drawn as they change.
    editor.update(cx, |editor, cx| {
        editor.set(
            1,
            property("shape"),
            Box::new(ParticleEmitterShape::Cone),
            cx,
        );
        let keys = vec![SizeKey::default(); 3];
        editor.set(1, property("size_over_life"), Box::new(keys), cx);
    });
    draw(cx);
    let smoke = editor.read_with(cx, |editor, _| editor.document().emitters()[1].clone());
    assert_eq!(smoke.shape, ParticleEmitterShape::Cone);
    assert_eq!(smoke.size_over_life.len(), 3);

    editor.update(cx, |editor, cx| editor.act(ListAction::Remove, cx));
    draw(cx);
    editor.update(cx, |editor, cx| editor.undo(cx));
    draw(cx);
    let held = editor.read_with(cx, |editor, _| editor.document().emitters().to_vec());
    assert_eq!(held.len(), 2);
    assert_eq!(held[1], smoke);

    editor.update(cx, |editor, cx| editor.save(cx));
    ui_common::document_io::wait_for_writes();
    cx.run_until_parked();
    let saved = engine_fs::virtual_fs::read_to_string(&path).unwrap();
    let saved = particles_component::effect::ParticleEffect::from_json(&saved).unwrap();
    assert_eq!(saved.emitters, held);
}

/// The asset tools replace an open effect as one step, and it is saved.
#[gpui::test]
fn an_open_effect_is_replaced_as_one_step_and_saved(cx: &mut TestAppContext) {
    use plugin_editor_api::{AssetEditor, OpenAssetState};

    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fire.particles");
    let first = br#"{ "emitters": [{ "name": "Flames" }] }"#;
    engine_fs::virtual_fs::write_file(&path, first).unwrap();
    let (editor, cx) = open(cx, path.clone());

    let tools = AssetEditor::of::<ParticleEffectEditor>();
    let look = |cx: &mut VisualTestContext| cx.update(|_, cx| (tools.look)(&path, cx));
    let Some(OpenAssetState::Ready { text, saved, .. }) = look(cx) else {
        panic!("the effect was not read")
    };
    assert!(saved && text.contains("Flames"));

    let next = text.replace("Flames", "Smoke");
    cx.update(|_, cx| (tools.replace)(&path, &next, cx))
        .unwrap();
    ui_common::document_io::wait_for_writes();
    draw(cx);
    let Some(OpenAssetState::Ready { text, saved, .. }) = look(cx) else {
        panic!("the effect is gone")
    };
    assert!(saved && text == next);
    assert_eq!(engine_fs::virtual_fs::read_to_string(&path).unwrap(), next);

    editor.update(cx, |editor, cx| {
        editor.undo(cx);
        assert_eq!(editor.document().emitters()[0].name, "Flames");
        assert!(!editor.document().can_undo());
    });
}

/// The panel shows how full the particle pool is, and warns when it ran out.
#[gpui::test]
fn a_full_particle_pool_is_warned_of(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fire.particles");
    engine_fs::virtual_fs::write_file(&path, br#"{ "emitters": [{ "name": "Flames" }] }"#).unwrap();
    helio_pass_corona::report_pool_use(10, 100, false);
    let (editor, cx) = open(cx, path);
    assert!(cx.debug_bounds("particle-pool-full").is_none());
    helio_pass_corona::report_pool_use(100, 100, true);
    // A window looks again within a tenth of a second; the one of a test does not.
    editor.update(cx, |editor, cx| editor.look_at_pool(cx));
    draw(cx);
    assert!(cx.debug_bounds("particle-pool-full").is_some());
}
