//! An open effect: its file, its emitters, and the history of its edits.

use rust_i18n::t;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use helio_pass_corona::PARTICLE_EFFECT_EMITTERS;
use particles_component::effect::ParticleEffect;
use particles_component::emitter::ParticleEmitter;
use plugin_editor_api::undo::lock;
use plugin_editor_api::{DocumentId, SharedHistory, UndoEntry, UndoService};
use serde_json::Value as Json;
use ui::collab::Change;

/// Edits of one field closer together than this are one step (a drag).
const GESTURE: Duration = Duration::from_millis(900);

/// One step of the history: the fields it changed, so undoing it keeps what
/// others changed since.
pub struct EffectEdit {
    label: String,
    change: Change,
    /// The field it edited, when it can be part of a drag.
    field: Option<String>,
    at: Instant,
}

impl UndoEntry for EffectEdit {
    fn label(&self) -> String {
        // The step names are kept in English and translated as they are
        // shown; a property's display name passes through.
        match self.label.as_str() {
            "Add emitter" => t!("Particles.List.Add").to_string(),
            "Duplicate emitter" => t!("Particles.List.Duplicate").to_string(),
            "Remove emitter" => t!("Particles.List.Remove").to_string(),
            "Move emitter up" => t!("Particles.List.MoveUp").to_string(),
            "Move emitter down" => t!("Particles.List.MoveDown").to_string(),
            "Turn emitter on or off" => t!("Particles.History.Toggle").to_string(),
            other => other.to_string(),
        }
    }

    fn merge(&mut self, next: &Self) -> bool {
        let one_gesture = self.field.is_some()
            && self.field == next.field
            && next.at.saturating_duration_since(self.at) < GESTURE;
        if one_gesture {
            self.at = next.at;
            self.change.merge(&next.change);
        }
        one_gesture
    }
}

/// What can be done to the list of emitters, besides editing one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListAction {
    Add,
    Duplicate,
    Remove,
    Up,
    Down,
}

pub struct EffectDocument {
    path: PathBuf,
    effect: ParticleEffect,
    history: SharedHistory<EffectEdit>,
    /// Why the file could not be read. It is never written over.
    unreadable: Option<String>,
    save_error: Option<String>,
    /// Others' edits are in no history of ours, and not saved either.
    unsaved_from_others: bool,
}

impl EffectDocument {
    pub fn open(path: PathBuf) -> Self {
        let mut document = Self {
            path,
            effect: ParticleEffect::default(),
            history: Default::default(),
            unreadable: None,
            save_error: None,
            unsaved_from_others: false,
        };
        match engine_fs::virtual_fs::read_to_string(&document.path)
            .map_err(|error| error.to_string())
            .and_then(|text| ParticleEffect::from_json(&text))
        {
            Ok(effect) => document.effect = effect,
            Err(error) => document.unreadable = Some(error),
        }
        document
    }

    /// Lets the host's Edit menu see this file's history.
    pub fn adopt_undo(&self, service: &UndoService) {
        service.adopt(&DocumentId::for_path(&self.path), &self.history);
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn emitters(&self) -> &[ParticleEmitter] {
        &self.effect.emitters
    }

    pub fn unreadable(&self) -> Option<&str> {
        self.unreadable.as_deref()
    }

    pub fn save_error(&self) -> Option<&str> {
        self.save_error.as_deref()
    }

    pub fn is_dirty(&self) -> bool {
        self.unsaved_from_others || lock(&self.history).is_dirty()
    }

    pub fn can_undo(&self) -> bool {
        lock(&self.history).can_undo()
    }

    pub fn can_redo(&self) -> bool {
        lock(&self.history).can_redo()
    }

    /// The effect as shared editing sees it; none while it is not the file's.
    pub fn shared(&self) -> Option<Json> {
        self.unreadable
            .is_none()
            .then(|| serde_json::to_value(&self.effect).ok())?
    }

    /// Takes in what others made of it. Returns whether it changed.
    pub fn take_shared(&mut self, model: Json) -> bool {
        if self.unreadable.is_some() || !self.replace(model) {
            return false;
        }
        self.unsaved_from_others = true;
        true
    }

    fn replace(&mut self, model: Json) -> bool {
        match serde_json::from_value::<ParticleEffect>(model) {
            Ok(effect) if effect != self.effect => {
                self.effect = effect;
                true
            }
            Ok(_) => false,
            Err(error) => {
                tracing::warn!("'{}': {error}", self.path.display());
                false
            }
        }
    }

    /// Changes the effect as one step called `label`; `field` names what a
    /// drag edits over and over. Returns whether it changed.
    pub fn edit(
        &mut self,
        label: impl Into<String>,
        field: Option<String>,
        change: impl FnOnce(&mut ParticleEffect),
    ) -> bool {
        if self.unreadable.is_some() {
            return false;
        }
        let before = self.effect.clone();
        change(&mut self.effect);
        if self.effect == before {
            return false;
        }
        let value = |effect: &ParticleEffect| serde_json::to_value(effect).unwrap_or_default();
        lock(&self.history).push(EffectEdit {
            label: label.into(),
            change: Change::between(&value(&before), &value(&self.effect)),
            field,
            at: Instant::now(),
        });
        true
    }

    /// Whether `action` does anything to the emitter at `at`.
    pub fn can(&self, action: ListAction, at: usize) -> bool {
        let held = self.effect.emitters.len();
        self.unreadable.is_none()
            && match action {
                ListAction::Add => held < PARTICLE_EFFECT_EMITTERS,
                ListAction::Duplicate => at < held && held < PARTICLE_EFFECT_EMITTERS,
                ListAction::Remove => at < held,
                ListAction::Up => at > 0 && at < held,
                ListAction::Down => at + 1 < held,
            }
    }

    /// Does `action` to the emitter at `at`. Returns the emitter to show.
    pub fn act(&mut self, action: ListAction, at: usize) -> usize {
        if !self.can(action, at) {
            return at;
        }
        let (label, to) = match action {
            ListAction::Add => ("Add emitter", self.effect.emitters.len()),
            ListAction::Duplicate => ("Duplicate emitter", at + 1),
            ListAction::Remove => ("Remove emitter", at.saturating_sub(1)),
            ListAction::Up => ("Move emitter up", at - 1),
            ListAction::Down => ("Move emitter down", at + 1),
        };
        self.edit(label, None, |effect| {
            let emitters = &mut effect.emitters;
            match action {
                ListAction::Add => emitters.push(ParticleEmitter {
                    name: format!("Emitter {}", emitters.len() + 1),
                    ..Default::default()
                }),
                ListAction::Duplicate => {
                    let mut copy = emitters[at].clone();
                    copy.name = format!("{} copy", copy.name).trim_start().to_owned();
                    emitters.insert(to, copy);
                }
                ListAction::Remove => {
                    emitters.remove(at);
                }
                ListAction::Up | ListAction::Down => emitters.swap(at, to),
            }
        });
        to
    }

    pub fn undo(&mut self) -> bool {
        self.replay(true)
    }

    pub fn redo(&mut self) -> bool {
        self.replay(false)
    }

    fn replay(&mut self, back: bool) -> bool {
        let Ok(now) = serde_json::to_value(&self.effect) else {
            return false;
        };
        let history = self.history.clone();
        let mut next = None;
        let mut take = |edit: &mut EffectEdit| {
            next = Some(match back {
                true => edit.change.revert(&now),
                false => edit.change.redo(&now),
            });
            true
        };
        match back {
            true => lock(&history).undo(&mut take),
            false => lock(&history).redo(&mut take),
        };
        next.is_some_and(|next| self.replace(next))
    }

    pub fn save(&mut self) {
        if self.unreadable.is_some() {
            return;
        }
        let written = self.effect.to_json().and_then(|text| {
            engine_fs::virtual_fs::write_file(&self.path, text.as_bytes())
                .map_err(|error| error.to_string())
        });
        self.save_error = written.err();
        match &self.save_error {
            None => {
                lock(&self.history).mark_saved();
                self.unsaved_from_others = false;
            }
            Some(error) => tracing::error!("could not save '{}': {error}", self.path.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(text: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fire.particles");
        engine_fs::virtual_fs::write_file(&path, text.as_bytes()).unwrap();
        (dir, path)
    }

    fn names(document: &EffectDocument) -> Vec<&str> {
        document
            .emitters()
            .iter()
            .map(|e| e.name.as_str())
            .collect()
    }

    #[test]
    fn a_drag_is_one_step_and_saving_marks_the_file_clean() {
        let (_dir, path) = file(r#"{ "emitters": [{ "name": "Fire" }] }"#);
        let mut document = EffectDocument::open(path.clone());
        assert!(!document.is_dirty());
        for rate in [10.0, 20.0, 30.0] {
            document.edit("Rate", Some("0.rate".into()), |effect| {
                effect.emitters[0].rate = rate;
            });
        }
        assert!(document.is_dirty());
        document.save();
        assert!(!document.is_dirty());
        assert_eq!(EffectDocument::open(path).emitters()[0].rate, 30.0);
        assert!(document.undo());
        assert_eq!(document.emitters()[0].rate, ParticleEmitter::default().rate);
        assert!(!document.can_undo());
        assert!(document.redo());
        assert_eq!(document.emitters()[0].rate, 30.0);
    }

    #[test]
    fn emitters_are_added_copied_moved_and_removed_up_to_the_most_an_effect_plays() {
        let (_dir, path) = file("{}");
        let mut document = EffectDocument::open(path);
        let mut at = document.act(ListAction::Add, 0);
        at = document.act(ListAction::Duplicate, at);
        assert_eq!(
            (at, names(&document)),
            (1, vec!["Emitter 1", "Emitter 1 copy"])
        );
        at = document.act(ListAction::Up, at);
        assert_eq!(
            (at, names(&document)),
            (0, vec!["Emitter 1 copy", "Emitter 1"])
        );
        assert!(!document.can(ListAction::Up, 0));
        at = document.act(ListAction::Remove, at);
        assert_eq!((at, names(&document)), (0, vec!["Emitter 1"]));
        for _ in 0..PARTICLE_EFFECT_EMITTERS * 2 {
            document.act(ListAction::Add, 0);
        }
        assert_eq!(document.emitters().len(), PARTICLE_EFFECT_EMITTERS);
        while document.undo() {}
        assert!(document.emitters().is_empty() && !document.is_dirty());
    }

    #[test]
    fn a_file_that_does_not_read_is_never_written_over() {
        let (_dir, path) = file("{ not an effect");
        let mut document = EffectDocument::open(path.clone());
        assert!(document.unreadable().is_some());
        assert_eq!(document.act(ListAction::Add, 0), 0);
        document.save();
        assert_eq!(
            engine_fs::virtual_fs::read_to_string(&path).unwrap(),
            "{ not an effect"
        );
    }
}
