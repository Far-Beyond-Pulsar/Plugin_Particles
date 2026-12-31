//! What the Problems panel says when a level has more emitters than are
//! played at once: those past the limit show nothing.

use std::sync::atomic::{AtomicU32, Ordering};

use helio_pass_corona::MAX_PARTICLE_INSTANCES;
use pulsar_findings::{Category, Finding, Severity};
use pulsar_scene_model::attachments::{ComponentOwner, enabled_components};
use pulsar_scenedb::phase::SimulateA;
use pulsar_scenedb::{ChangeCursor, ChangeRead, ComponentChange, Subsystem, World};

use crate::ParticleEmitterComponent;

/// Counts the emitters of a scene when one changed.
pub struct EmitterLimit {
    source: String,
    /// Of the emitters and of who has them.
    cursors: Option<[ChangeCursor; 2]>,
    changes: Vec<ComponentChange>,
    told: Vec<Finding>,
}

impl Default for EmitterLimit {
    fn default() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        Self {
            source: format!("Particles#{}", NEXT.fetch_add(1, Ordering::Relaxed)),
            cursors: None,
            changes: Vec::new(),
            told: Vec::new(),
        }
    }
}

impl Drop for EmitterLimit {
    fn drop(&mut self) {
        if !self.told.is_empty() {
            pulsar_findings::publish(&self.source, Vec::new());
        }
    }
}

impl EmitterLimit {
    pub const NAME: &'static str = "particles.limit";

    fn changed(&mut self, world: &World) -> bool {
        let Some(cursors) = &mut self.cursors else {
            self.cursors = Some([
                world.open_change_cursor::<ParticleEmitterComponent>(),
                world.open_change_cursor::<ComponentOwner>(),
            ]);
            return true;
        };
        self.changes.clear();
        let mut lost = false;
        for cursor in cursors {
            lost |= matches!(
                world.read_changes(cursor, &mut self.changes),
                ChangeRead::Overflowed
            );
        }
        lost || !self.changes.is_empty()
    }
}

impl Subsystem for EmitterLimit {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    fn simulate_a(&mut self, world: &mut World, _witness: &SimulateA) {
        if !self.changed(world) {
            return;
        }
        let found = findings(world);
        if found == self.told {
            return;
        }
        for finding in &found {
            tracing::warn!("{}: {}", finding.title, finding.detail);
        }
        pulsar_findings::publish(&self.source, found.clone());
        self.told = found;
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// That some of the world's emitters are not played, if so.
pub fn findings(world: &World) -> Vec<Finding> {
    let count = enabled_components::<ParticleEmitterComponent>(world)
        .filter(|(_, _, emitter)| emitter.enabled)
        .count();
    let most = MAX_PARTICLE_INSTANCES as usize;
    if count <= most {
        return Vec::new();
    }
    vec![
        Finding::new(
            "too many emitters",
            Category::Project,
            Severity::Warning,
            "Some particle emitters show nothing: the level has too many",
        )
        .detail(format!(
            "The level has {count} enabled Particle Emitters and {most} are played at once. \
             Disable those that are far away, or put several emitters into one effect file."
        ))
        .subject("Particles"),
    ]
}
