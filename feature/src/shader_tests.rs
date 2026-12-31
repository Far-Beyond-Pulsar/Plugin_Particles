//! The pass's programs parse and validate, so a shader mistake fails here and
//! not on a GPU.

use helio_core::shader::{resolve_with, ShaderSnippet};

fn validate(
    label: &str,
    source: &str,
    snippets: &[ShaderSnippet],
    entries: &[&str],
) -> naga::Module {
    let source = resolve_with(source, snippets);
    let module = naga::front::wgsl::parse_str(&source)
        .unwrap_or_else(|e| panic!("{label}: {}", e.emit_to_string(&source)));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap_or_else(|e| panic!("{label}: {}", e.emit_to_string(&source)));
    for entry in entries {
        assert!(
            module.entry_points.iter().any(|e| e.name == *entry),
            "{label} has {entry}"
        );
    }
    module
}

#[test]
fn the_simulation_validates() {
    let module = validate(
        "particle_sim",
        include_str!("../shaders/particle_sim.wgsl"),
        &crate::sim::Simulation::snippets(),
        &["cs_adopt", "cs_near", "cs_simulate", "cs_spawn"],
    );
    let mut layouter = naga::proc::Layouter::default();
    layouter.update(module.to_ctx()).unwrap();
    let (reach, _) = module
        .types
        .iter()
        .find(|(_, ty)| ty.name.as_deref() == Some("Reach"))
        .expect("the reach is declared");
    assert_eq!(u64::from(layouter[reach].size), crate::sim::REACH_BYTES);
}

#[test]
fn the_shading_and_lighting_validate() {
    validate(
        "particle_shade",
        include_str!("../shaders/particle_shade.wgsl"),
        &crate::shade::SHADE_SNIPPETS,
        &["cs_shade", "cs_shade_through", "cs_fall", "cs_splash"],
    );
    validate(
        "particle_light",
        include_str!("../shaders/particle_light.wgsl"),
        &crate::shade::Shading::light_snippets(),
        &["cs_light"],
    );
}

#[test]
fn the_traced_lighting_validates_on_every_texture_table() {
    for table in tables() {
        validate(
            "particle_light, traced",
            &crate::shade::traced_light_source(table),
            &crate::shade::Shading::traced_light_snippets(),
            &["cs_light"],
        );
    }
}

/// The ways a device binds the project's textures.
fn tables() -> [helio_mats::MaterialBindingConfig; 2] {
    use helio_mats::MaterialBindingMode::{BindingArray, Expanded};
    [BindingArray, Expanded].map(|mode| helio_mats::MaterialBindingConfig {
        mode,
        max_textures: 11,
    })
}

#[test]
fn the_drawing_validates_on_every_texture_table() {
    use helio_mats::ProgramRole;
    for table in tables() {
        for (role, entry) in [
            (ProgramRole::Shading, "fs_reactive"),
            (ProgramRole::Feedback, "fs_feedback"),
        ] {
            validate(
                "particle_draw",
                &crate::draw::source(table, role),
                &crate::draw::SNIPPETS,
                &["vs_main", entry],
            );
        }
    }
}
