//! The effect editor's panel: the emitters on the left, the chosen one's
//! properties in the shared inspector on the right.

use rust_i18n::t;
use std::any::Any;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use helio_pass_corona::{PoolUse, pool_use};
use particles_component::effect::ParticleEffect;
use particles_component::emitter::{ParticleEmitter, ParticleEmitterShape};
use plugin_editor_api::{EditsAsset, OpenAssetState, Redo, Undo, UndoService, track_asset};
use pulsar_reflection::{EngineClass as _, PropertyMetadata};
use ui::button::{Button, ButtonVariants as _};
use ui::collab::{ModelShare, SharedModel, share_model};
use ui::dock::{Panel, PanelEvent};
use ui::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex,
    v_flex,
};
use ui_common::document_io;
use ui_common::inspector_model::{CardDesc, PropDesc};
use ui_common::{Inspector, InspectorRow, PropertyStateManager, render_limited_property_row};

use crate::document::{EffectDocument, ListAction};

const CLASS: &str = "ParticleEmitter";
/// The one card of the inspector: the chosen emitter.
const CARD: &str = "emitter";

pub struct ParticleEffectEditor {
    document: EffectDocument,
    chosen: usize,
    /// An emitter's reflected properties, in the inspector's order.
    properties: Arc<Vec<PropertyMetadata>>,
    inspector: Inspector<Self>,
    editors: PropertyStateManager,
    focus: FocusHandle,
    /// The particle pool of the level playing, as last seen.
    pool: Option<PoolUse>,
    _share: ModelShare,
    /// Reads the file once; the effect is not shown until it has.
    _load: Task<()>,
}

/// Whether `emitter` reads the property `name` as it is set up now.
fn reads(emitter: &ParticleEmitter, name: &str) -> bool {
    use ParticleEmitterShape::*;
    match name {
        "radius" => matches!(emitter.shape, Sphere | Cone | Ring),
        "extents" => emitter.shape == Box,
        "angle" => emitter.shape == Cone,
        "thickness" => emitter.shape == Ring,
        "wind" => emitter.drag > 0.0,
        "turbulence_size" | "turbulence_speed" => emitter.turbulence > 0.0,
        "collision_radius" | "bounce" | "friction" | "collision_loss" => emitter.collide,
        "sprite" => emitter.texture.is_empty(),
        "flipbook_random" => true,
        _ if name.starts_with("flipbook_") => !emitter.texture.is_empty(),
        _ => true,
    }
}

/// How the asset tools read and replace an open effect.
impl EditsAsset for ParticleEffectEditor {
    fn asset_path(&self) -> Option<&Path> {
        Some(self.document.path())
    }

    fn asset_state(&self, _cx: &App) -> OpenAssetState {
        if self.document.is_loading() {
            return OpenAssetState::Reading;
        }
        if let Some(why) = self.document.unreadable() {
            return OpenAssetState::Unreadable(why.to_owned());
        }
        match self.document.effect().to_json() {
            Ok(text) => OpenAssetState::Ready {
                text,
                saved: !self.document.is_dirty(),
                save_failed: self.document.save_error().map(str::to_owned),
            },
            Err(why) => OpenAssetState::Unreadable(why),
        }
    }

    fn replace_asset(&mut self, text: &str, cx: &mut Context<Self>) -> Result<(), String> {
        if !self.document.readable() {
            return Err("its editor has not read it".to_owned());
        }
        self.document
            .replace_effect(ParticleEffect::from_json(text)?);
        self.changed(cx);
        self.save(cx);
        Ok(())
    }
}

impl ParticleEffectEditor {
    pub fn new(
        path: PathBuf,
        undo: Option<&UndoService>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        track_asset(cx);
        let load = document_io::read(cx, &path, EffectDocument::read, |editor, read, cx| {
            editor.document.loaded(read);
            editor.changed(cx);
        });
        let document = EffectDocument::loading(path);
        if let Some(undo) = undo {
            document.adopt_undo(undo);
        }
        let mut editors = PropertyStateManager::new().with_cached_rows();
        let this = cx.weak_entity();
        editors.set_wake(Arc::new(move |cx: &mut App| {
            // The panel is gone when its tab closed first.
            let _ = this.update(cx, |_, cx| cx.notify());
        }));
        let mut editor = Self {
            document,
            chosen: 0,
            properties: Arc::new(ParticleEmitter::default().get_properties()),
            inspector: Inspector::new(
                "particle-emitter",
                ui_common::inspector::SearchPlaceholder::Translated(|| {
                    rust_i18n::t!("Particles.Panel.SearchProperties").into_owned()
                }),
                0,
                |editor: &mut Self| &mut editor.inspector,
                window,
                cx,
            ),
            editors,
            focus: cx.focus_handle(),
            pool: pool_use(),
            _share: share_model(&["emitters/**"], window, cx),
            _load: load,
        };
        editor.lay_out();
        // The counts change without the panel hearing of it.
        ui_common::frame_pump::spawn_frame_pump(&cx.entity(), window, |editor, _, cx| {
            editor.look_at_pool(cx);
        });
        editor
    }

    /// Shows the particle pool as it is now, where that is another than shown.
    pub(crate) fn look_at_pool(&mut self, cx: &mut Context<Self>) {
        let pool = pool_use();
        if self.pool != pool {
            self.pool = pool;
            cx.notify();
        }
    }

    pub fn document(&self) -> &EffectDocument {
        &self.document
    }

    /// The emitter whose properties are shown.
    pub fn chosen(&self) -> usize {
        self.chosen
    }

    fn emitter(&self) -> Option<&ParticleEmitter> {
        self.document.emitters().get(self.chosen)
    }

    /// Tells the inspector which properties the chosen emitter shows.
    fn lay_out(&mut self) {
        let cards = self.emitter().map(|emitter| CardDesc {
            key: CARD.to_owned(),
            title: match emitter.name.as_str() {
                "" => t!("Particles.Panel.Emitter").to_string(),
                name => name.to_owned(),
            },
            props: self
                .properties
                .iter()
                .filter(|property| reads(emitter, property.name))
                .map(|property| PropDesc {
                    name: property.name.to_owned(),
                    display_name: property.display_name.clone(),
                    category: property.category.map(str::to_owned),
                    category_color: property.category_color.map(str::to_owned),
                    category_default_collapsed: property.category_default_collapsed,
                    category_order: property.category_order,
                    extra_rows: 0,
                })
                .collect(),
            custom: false,
            note: None,
        });
        self.inspector.set_cards(cards.into_iter().collect());
    }

    /// The effect changed other than through a property's own editor.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.chosen = self
            .chosen
            .min(self.document.emitters().len().saturating_sub(1));
        self.editors.mark_stale(CARD);
        self.lay_out();
        cx.notify();
    }

    pub fn choose(&mut self, at: usize, cx: &mut Context<Self>) {
        if self.chosen != at {
            self.chosen = at;
            // Another emitter: nothing half typed or open carries over.
            self.editors.clear();
            self.changed(cx);
        }
    }

    pub fn act(&mut self, action: ListAction, cx: &mut Context<Self>) {
        self.chosen = self.document.act(action, self.chosen);
        self.editors.clear();
        self.changed(cx);
    }

    /// Turns the emitter at `at` on or off.
    pub fn toggle(&mut self, at: usize, cx: &mut Context<Self>) {
        self.document
            .edit("Turn emitter on or off", None, |effect| {
                if let Some(emitter) = effect.emitters.get_mut(at) {
                    emitter.enabled = !emitter.enabled;
                }
            });
        self.changed(cx);
    }

    /// Sets the property at `property` of the emitter at `at`.
    pub fn set(
        &mut self,
        at: usize,
        property: usize,
        value: Box<dyn Any + Send>,
        cx: &mut Context<Self>,
    ) {
        let properties = self.properties.clone();
        let Some(property) = properties.get(property) else {
            return;
        };
        let field = format!("{at}.{}", property.name);
        self.document
            .edit(property.display_name.clone(), Some(field), |effect| {
                if let Some(emitter) = effect.emitters.get_mut(at) {
                    (property.setter)(emitter, value);
                }
            });
        self.lay_out();
        cx.notify();
    }

    /// Writes the effect off the UI thread; it stays unsaved until the file
    /// has it.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        if let Some((effect, text)) = self.document.to_write() {
            document_io::write(
                cx,
                self.document.path().to_path_buf(),
                move |path| {
                    engine_fs::virtual_fs::save_file(path, text.as_bytes())
                        .map_err(|error| error.to_string())
                },
                move |editor, result, cx| {
                    editor.document.written(&effect, result);
                    cx.notify();
                },
            );
        }
        cx.notify();
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if self.document.undo() {
            self.changed(cx);
        }
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        if self.document.redo() {
            self.changed(cx);
        }
    }

    fn property_row(
        &mut self,
        row: InspectorRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (card, shown, child) = match row {
            InspectorRow::Property { card, prop } => (card, prop, None),
            InspectorRow::Child { card, prop, ix } => (card, prop, Some(ix)),
            InspectorRow::Leading(_) | InspectorRow::Body { .. } => {
                return Empty.into_any_element();
            }
        };
        let at = self.chosen;
        let properties = self.properties.clone();
        let found = self
            .inspector
            .card(card)
            .and_then(|card| card.props.get(shown))
            .and_then(|shown| properties.iter().position(|p| p.name == shown.name));
        let (Some(index), Some(emitter)) = (found, self.document.emitters().get(at)) else {
            return Empty.into_any_element();
        };
        let property = &properties[index];
        let element = match child {
            Some(ix) => match self.editors.virtual_rows(CARD, property.name) {
                Some(rows) => rows.render_row(ix, window, cx),
                None => return Empty.into_any_element(),
            },
            None => {
                let value = (property.getter)(emitter);
                let this = cx.weak_entity();
                render_limited_property_row(
                    &mut self.editors,
                    "particle-emitter",
                    CARD,
                    CLASS,
                    &property.display_name,
                    property.name,
                    property.type_info,
                    property.limits,
                    value.as_ref(),
                    Arc::new(
                        move |value: Box<dyn Any + Send>, _: &mut Window, cx: &mut App| {
                            // The panel is gone when its tab closed first.
                            let _ = this.update(cx, |this, cx| this.set(at, index, value, cx));
                        },
                    ),
                    window,
                    cx,
                )
            }
        };
        self.inspector.wrap_row(card, shown, element, cx)
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let dirty = self.document.is_dirty();
        let readable = self.document.readable();
        h_flex()
            .w_full()
            .flex_shrink_0()
            .h(px(36.0))
            .px_2()
            .gap_1()
            .items_center()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Button::new("save-effect")
                    .icon(IconName::FloppyDisk)
                    .label(t!("Particles.Button.Save").to_string())
                    .small()
                    .when(dirty, |button| button.primary())
                    .when(!dirty, |button| button.ghost())
                    .disabled(!readable)
                    .tooltip(t!("Particles.Button.SaveTooltip").to_string())
                    .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
            )
            .child(
                Button::new("undo-effect")
                    .icon(IconName::Undo)
                    .ghost()
                    .small()
                    .disabled(!self.document.can_undo())
                    .tooltip(t!("Particles.Button.Undo").to_string())
                    .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
            )
            .child(
                Button::new("redo-effect")
                    .icon(IconName::Redo)
                    .ghost()
                    .small()
                    .disabled(!self.document.can_redo())
                    .tooltip(t!("Particles.Button.Redo").to_string())
                    .on_click(cx.listener(|this, _, _, cx| this.redo(cx))),
            )
    }

    /// A line under the toolbar when the file has a problem.
    fn problem(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let text = match (self.document.unreadable(), self.document.save_error()) {
            (Some(error), _) => t!("Particles.Error.Unreadable", error = error).to_string(),
            (None, Some(error)) => t!("Particles.Error.Save", error = error).to_string(),
            (None, None) => return None,
        };
        Some(
            div()
                .w_full()
                .px_3()
                .py_2()
                .text_sm()
                .text_color(cx.theme().danger)
                .border_b_1()
                .border_color(cx.theme().border)
                .child(text),
        )
    }

    /// A warning while the pool has no room for every particle asked for.
    fn pool_full(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        self.pool.filter(|pool| pool.full).map(|_| {
            ui_common::chrome::banner(cx.theme().warning)
                .debug_selector(|| "particle-pool-full".to_owned())
                .child(Icon::new(IconName::TriangleAlert).xsmall())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .child(t!("Particles.Pool.Full").to_string()),
                )
        })
    }

    /// How many particles are alive, of every effect, and of how many.
    fn pool_line(&self, cx: &App) -> impl IntoElement + use<> {
        let text = match self.pool {
            Some(pool) => t!(
                "Particles.Pool.Use",
                live = pool.live,
                capacity = pool.capacity,
                percent = u64::from(pool.live) * 100 / u64::from(pool.capacity.max(1))
            ),
            None => t!("Particles.Pool.Idle"),
        };
        ui_common::chrome::status_bar(cx)
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(text.to_string())
    }

    fn list_button(
        &self,
        action: ListAction,
        icon: IconName,
        id: &'static str,
        tooltip: String,
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(id)
            .icon(icon)
            .ghost()
            .xsmall()
            .tooltip(tooltip)
            .disabled(!self.document.can(action, self.chosen))
            .on_click(cx.listener(move |this, _, _, cx| this.act(action, cx)))
    }

    fn emitter_list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let actions = [
            (
                ListAction::Add,
                IconName::Plus,
                "Add emitter",
                t!("Particles.List.Add").to_string(),
            ),
            (
                ListAction::Duplicate,
                IconName::Copy,
                "Duplicate emitter",
                t!("Particles.List.Duplicate").to_string(),
            ),
            (
                ListAction::Up,
                IconName::ArrowUp,
                "Move emitter up",
                t!("Particles.List.MoveUp").to_string(),
            ),
            (
                ListAction::Down,
                IconName::ArrowDown,
                "Move emitter down",
                t!("Particles.List.MoveDown").to_string(),
            ),
            (
                ListAction::Remove,
                IconName::Trash,
                "Remove emitter",
                t!("Particles.List.Remove").to_string(),
            ),
        ];
        let buttons: Vec<Button> = actions
            .into_iter()
            .map(|(action, icon, id, tooltip)| self.list_button(action, icon, id, tooltip, cx))
            .collect();
        let rows: Vec<_> =
            self.document
                .emitters()
                .iter()
                .enumerate()
                .map(|(at, emitter)| {
                    let theme = cx.theme();
                    h_flex()
                        .id(("emitter", at))
                        .debug_selector(move || format!("emitter-{at}"))
                        .w_full()
                        .px_2()
                        .py_1()
                        .gap_2()
                        .items_center()
                        .text_sm()
                        .cursor_pointer()
                        .when(at == self.chosen, |row| row.bg(theme.accent))
                        .when(!emitter.enabled, |row| {
                            row.text_color(theme.muted_foreground)
                        })
                        .child(
                            Button::new(("emitter-shown", at))
                                .icon(match emitter.enabled {
                                    true => IconName::Eye,
                                    false => IconName::EyeClosed,
                                })
                                .ghost()
                                .xsmall()
                                .tooltip(t!("Particles.List.Toggle").to_string())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle(at, cx);
                                })),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(
                            match emitter.name.as_str() {
                                "" => {
                                    t!("Particles.Panel.EmitterNumber", number = at + 1).to_string()
                                }
                                name => name.to_owned(),
                            },
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| this.choose(at, cx)))
                })
                .collect();
        v_flex()
            .w(px(220.0))
            .h_full()
            .flex_shrink_0()
            .border_r_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .w_full()
                    .px_2()
                    .py_1()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .child(t!("Particles.Panel.Emitters").to_string()),
                    )
                    .child(h_flex().children(buttons)),
            )
            .children(rows)
    }
}

impl SharedModel for ParticleEffectEditor {
    fn shared_file(&self, _cx: &App) -> Option<PathBuf> {
        let readable = self.document.readable();
        readable.then(|| self.document.path().to_path_buf())
    }

    fn shared_snapshot(&self, _cx: &App) -> Option<serde_json::Value> {
        self.document.shared()
    }

    fn shared_apply(
        &mut self,
        model: serde_json::Value,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.document.take_shared(model) {
            self.changed(cx);
        }
    }
}

impl EventEmitter<PanelEvent> for ParticleEffectEditor {}

impl Focusable for ParticleEffectEditor {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Panel for ParticleEffectEditor {
    fn panel_name(&self) -> &'static str {
        "particle_effect_editor"
    }

    fn tab_name(&self, _cx: &App) -> Option<SharedString> {
        let name = self.document.path().file_name()?;
        Some(name.to_string_lossy().into_owned().into())
    }

    fn tab_icon(&self, _cx: &App) -> Option<IconName> {
        Some(crate::provider::ICON)
    }

    fn tab_unsaved(&self, _cx: &App) -> bool {
        self.document.is_dirty()
    }

    fn panel_file_path(&self, _cx: &App) -> Option<PathBuf> {
        Some(self.document.path().to_path_buf())
    }

    fn title(&self, _window: &Window, cx: &App) -> AnyElement {
        self.tab_name(cx)
            .unwrap_or_else(|| t!("Particles.Panel.Effect").to_string().into())
            .into_any_element()
    }
}

impl Render for ParticleEffectEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.document.is_loading() {
            return document_io::loading_view(cx);
        }
        for (card, property, rows) in self.editors.virtual_row_counts(cx) {
            self.inspector.set_extra_rows(&card, &property, rows);
        }
        let properties = match self.emitter() {
            Some(_) => self.inspector.render(Self::property_row, cx),
            None => div()
                .p_3()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(t!("Particles.Panel.Empty").to_string())
                .into_any_element(),
        };
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .bg(cx.theme().background)
            .on_action(cx.listener(|this, _: &Undo, _, cx| this.undo(cx)))
            .on_action(cx.listener(|this, _: &Redo, _, cx| this.redo(cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.modifiers.secondary() && event.keystroke.key == "s" {
                    this.save(cx);
                    cx.stop_propagation();
                }
            }))
            .child(self.toolbar(cx))
            .children(self.problem(cx))
            .children(self.pool_full(cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_start()
                    .child(self.emitter_list(cx))
                    .child(div().flex_1().min_w_0().h_full().child(properties)),
            )
            .child(self.pool_line(cx))
            .into_any_element()
    }
}
