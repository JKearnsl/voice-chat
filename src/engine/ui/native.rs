use super::{Action, Field, Menu};
use mod_api::client::widgets::{Button, ButtonSprites, Outcome, TextField, WidgetId, Widgets};
use mod_api::text::Text;
use mod_api::{ClientHost, DrawContext};

const TRANSPARENT_SPRITE: &str = "voice_chat:gui/transparent";

#[derive(Clone, Debug, PartialEq)]
pub(super) enum MountedKind {
    Button,
    Field {
        field: Field,
        max: usize,
        secret: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Mounted {
    pub(super) rect: [f32; 4],
    pub(super) action: Action,
    pub(super) label: String,
    pub(super) kind: MountedKind,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct FocusTarget {
    pub(super) rect: [f32; 4],
    pub(super) kind: mod_api::FocusKind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ScrollArea {
    pub(super) rect: [f32; 4],
    pub(super) amount: f32,
    pub(super) max: f32,
}

#[derive(Default)]
pub(super) struct NativeWidgets {
    group: Widgets,
    ids: Vec<WidgetId>,
    keys: Vec<Action>,
    last_menu_focus: Option<Field>,
}

pub(crate) struct NativeInput {
    pub(crate) handled: bool,
    pub(crate) action: Option<Action>,
}

impl NativeWidgets {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn action(&self, id: WidgetId) -> Option<&Action> {
        self.ids
            .iter()
            .position(|candidate| *candidate == id)
            .and_then(|index| self.keys.get(index))
    }

    fn button_at(&self, at: [f32; 2]) -> Option<WidgetId> {
        self.ids.iter().copied().find(|id| {
            self.group
                .button(*id)
                .is_some_and(|button| button.active && super::widgets::inside(button.rect, at))
        })
    }

    fn focused_action(&self) -> Option<&Action> {
        self.group.focused().and_then(|id| self.action(id))
    }

    fn focused_field(&self) -> Option<Field> {
        match self.focused_action() {
            Some(Action::Focus(field)) => Some(*field),
            _ => None,
        }
    }

    fn id_for(&self, action: &Action) -> Option<WidgetId> {
        self.keys
            .iter()
            .position(|candidate| candidate == action)
            .and_then(|index| self.ids.get(index).copied())
    }

    fn sync(
        &mut self,
        host: &dyn ClientHost,
        specs: &[Mounted],
        menu_focus: Option<Field>,
        values: &[(Field, String)],
    ) {
        let actions: Vec<Action> = specs.iter().map(|spec| spec.action.clone()).collect();
        let structure_changed = self.keys != actions;
        let previous_focus = self.focused_action().cloned();
        if structure_changed {
            let old_fields: Vec<(Field, TextField)> = specs
                .iter()
                .filter_map(|spec| match spec.kind {
                    MountedKind::Field { field, .. } => self
                        .id_for(&spec.action)
                        .and_then(|id| self.group.text_field(id).cloned())
                        .map(|text| (field, text)),
                    MountedKind::Button => None,
                })
                .collect();
            self.group = Widgets::new();
            self.ids.clear();
            self.keys = actions;
            for spec in specs {
                let id = match spec.kind {
                    MountedKind::Button => {
                        let mut button = Button::new(spec.rect, Text::literal(spec.label.clone()));
                        button.sprites = Some(ButtonSprites::new(TRANSPARENT_SPRITE));
                        self.group.add_button(button)
                    }
                    MountedKind::Field { field, max, secret } => {
                        let mut text = old_fields
                            .iter()
                            .find(|(candidate, _)| *candidate == field)
                            .map(|(_, text)| text.clone())
                            .unwrap_or_else(|| TextField::new(spec.rect, max.saturating_mul(2)));
                        text.rect = spec.rect;
                        text.bordered = false;
                        text.text_color = super::widgets::FIELD_INK;
                        text.message = spec.label.clone();
                        if secret {
                            text.set_formatter(|value, _| "*".repeat(value.chars().count()));
                        } else {
                            text.clear_formatter();
                        }
                        self.group.add_text_field(text)
                    }
                };
                self.ids.push(id);
            }
        } else {
            for (spec, id) in specs.iter().zip(self.ids.iter().copied()) {
                match spec.kind {
                    MountedKind::Button => {
                        if let Some(button) = self.group.button_mut(id) {
                            button.rect = spec.rect;
                            button.label = Text::literal(spec.label.clone());
                        }
                    }
                    MountedKind::Field { secret, .. } => {
                        if let Some(text) = self.group.text_field_mut(id) {
                            text.rect = spec.rect;
                            text.message = spec.label.clone();
                            text.text_color = super::widgets::FIELD_INK;
                            if secret {
                                text.set_formatter(|value, _| "*".repeat(value.chars().count()));
                            } else {
                                text.clear_formatter();
                            }
                        }
                    }
                }
            }
        }

        for (field, value) in values {
            let id = self.id_for(&Action::Focus(*field));
            if let Some(text) = id.and_then(|id| self.group.text_field_mut(id))
                && text.value() != value
            {
                text.set_value(value);
            }
        }

        let external_focus_change = menu_focus != self.last_menu_focus;
        if structure_changed || external_focus_change {
            let requested = if external_focus_change {
                menu_focus.map(Action::Focus)
            } else {
                menu_focus.map(Action::Focus).or(previous_focus)
            };
            let current = self.group.focused().and_then(|id| self.action(id)).cloned();
            let target = requested.and_then(|action| self.id_for(&action));
            if target != self.group.focused() && (target.is_some() || current.is_some()) {
                self.group.set_focus(host, target);
            }
        }
        self.last_menu_focus = menu_focus;
    }
}

impl Menu {
    pub(crate) fn sync_native(&mut self, host: &dyn ClientHost) {
        let specs = self.mounted.clone();
        let values: Vec<(Field, String)> = specs
            .iter()
            .filter_map(|spec| match spec.kind {
                MountedKind::Field { field, .. } => Some((field, self.field_mut(field).clone())),
                MountedKind::Button => None,
            })
            .collect();
        self.native.sync(host, &specs, self.focus, &values);
    }

    pub(crate) fn draw_native(
        &mut self,
        host: &dyn ClientHost,
        draw: &mut dyn DrawContext,
        mouse: [f32; 2],
    ) {
        let _ = self.native.group.draw(draw, host, mouse);
        for target in &self.focus_targets {
            draw.focus_target(target.rect, target.kind);
        }
        for area in &self.scroll_areas {
            draw.scroll_area(area.rect, area.amount, area.max);
        }
    }

    pub(super) fn focused_native_action(&self) -> Option<Action> {
        self.native.focused_action().cloned()
    }

    fn sync_native_focus(&mut self) {
        self.focus = self.native.focused_field();
        self.native.last_menu_focus = self.focus;
    }

    fn native_outcome(&mut self, outcome: Outcome) -> NativeInput {
        let mut action = None;
        match outcome {
            Outcome::Pressed(id) => {
                action = self.native.action(id).cloned();
            }
            Outcome::Changed(id) => {
                if let Some(Action::Focus(field)) = self.native.action(id).cloned() {
                    let value = self
                        .native
                        .group
                        .text_field_mut(id)
                        .map(|text| {
                            let clean = clean_field(field, text.value());
                            if clean != text.value() {
                                text.set_value(&clean);
                            }
                            text.value().to_owned()
                        })
                        .unwrap_or_default();
                    *self.field_mut(field) = value;
                }
            }
            Outcome::Submitted(id) => {
                action = match self.native.action(id) {
                    Some(Action::Focus(Field::JoinPassword)) => Some(Action::JoinWithPassword),
                    Some(Action::Focus(Field::Name | Field::Password)) => Some(Action::Create),
                    _ => None,
                };
            }
            Outcome::Ignored | Outcome::Handled => {}
            _ => {}
        }
        self.sync_native_focus();
        NativeInput {
            handled: outcome.handled(),
            action,
        }
    }

    pub(crate) fn native_mouse_pressed(
        &mut self,
        host: &dyn ClientHost,
        at: [f32; 2],
        button: i32,
        modifiers: u32,
    ) -> NativeInput {
        if button == 0
            && let Some(id) = self.native.button_at(at)
        {
            self.native.group.set_focus(host, Some(id));
            return self.native_outcome(Outcome::Pressed(id));
        }
        let outcome = self.native.group.mouse_pressed(host, at, button, modifiers);
        self.native_outcome(outcome)
    }

    pub(crate) fn native_mouse_released(&mut self, button: i32) -> bool {
        self.native.group.mouse_released(button).handled()
    }

    pub(crate) fn native_mouse_dragged(
        &mut self,
        host: &dyn ClientHost,
        at: [f32; 2],
        button: i32,
    ) -> bool {
        self.native.group.mouse_dragged(host, at, button).handled()
    }

    pub(crate) fn native_key(
        &mut self,
        host: &dyn ClientHost,
        key: &str,
        modifiers: u32,
    ) -> NativeInput {
        if matches!(
            key,
            "key.keyboard.enter" | "key.keyboard.keypad.enter" | "key.keyboard.space"
        ) && let Some(id) = self.native.group.focused().filter(|id| {
            self.native
                .group
                .button(*id)
                .is_some_and(|button| button.active)
        }) {
            return self.native_outcome(Outcome::Pressed(id));
        }
        let outcome = self.native.group.key_pressed(host, key, modifiers);
        self.native_outcome(outcome)
    }

    pub(crate) fn native_char(&mut self, host: &dyn ClientHost, c: char) -> NativeInput {
        if self
            .native
            .focused_field()
            .is_some_and(|field| is_password(field) && c == ' ')
        {
            return NativeInput {
                handled: true,
                action: None,
            };
        }
        let outcome = self.native.group.char_typed(host, c);
        self.native_outcome(outcome)
    }

    pub(super) fn reset_native(&mut self) {
        self.native.reset();
        self.mounted.clear();
        self.focus_targets.clear();
        self.scroll_areas.clear();
    }
}

fn is_password(field: Field) -> bool {
    matches!(field, Field::Password | Field::JoinPassword)
}

fn clean_field(field: Field, value: &str) -> String {
    let max = match field {
        Field::Name => super::NAME_MAX,
        Field::Search | Field::InviteSearch => super::SEARCH_MAX,
        Field::Password | Field::JoinPassword => super::PASSWORD_MAX,
    };
    value
        .chars()
        .filter(|c| !c.is_control() && !(is_password(field) && *c == ' '))
        .take(max)
        .collect()
}
