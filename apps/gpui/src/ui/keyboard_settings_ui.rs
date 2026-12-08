use bookie_gpui::keymap::{Chord, Command};
use bookie_gpui::theme::Theme;
use gpui::{Context, Entity, Keystroke, Window, div, prelude::*};
use gpui_kit::component::setting::{SettingField, SettingGroup, SettingItem};

use crate::GridView;
use crate::surfaces::{ButtonKind, button, unavailable_button};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsPage {
    Appearance = 0,
    #[cfg(test)]
    Data = 1,
    #[cfg(test)]
    Fonts = 2,
    Keyboard = 3,
    #[cfg(test)]
    Mcp = 4,
}

const MODIFIER_KEYS: [&str; 6] = ["shift", "control", "alt", "platform", "function", "capslock"];

impl GridView {
    pub(crate) fn open_settings_page(&mut self, page: SettingsPage, cx: &mut gpui::App) {
        self.tabs.open_settings();
        self.settings_page = (page, self.settings_page.1 + 1);
        self.sync_grid_owner(cx);
    }

    pub(crate) fn apply_loaded_keymap(&mut self, keymap: bookie_gpui::keymap::Keymap, ignored: Vec<String>) {
        self.keymap = keymap;
        self.keymap_ignored = ignored;
        if !self.keymap_ignored.is_empty() {
            let count = self.keymap_ignored.len();
            self.status = format!(
                "Ignored {count} shortcut{} from the saved file",
                if count == 1 { "" } else { "s" }
            );
        }
        self.editor_hint = crate::editor_placeholder(&self.keymap);
    }

    pub(crate) fn start_recording_shortcut(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        self.recording_shortcut = Some(command);
        self.pending_shortcut = None;
        self.status = format!("Press the new shortcut for {}, or Escape to cancel", command.title());
        self.focus_grid(window, cx);
        cx.notify();
    }

    pub(crate) fn record_shortcut_key(&mut self, stroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(command) = self.recording_shortcut else {
            return false;
        };
        let key = stroke.key.as_str();
        if MODIFIER_KEYS.contains(&key) {
            return true;
        }
        self.recording_shortcut = None;
        if key == "escape" {
            self.status = "Shortcut unchanged".into();
            cx.notify();
            return true;
        }
        let modifiers = stroke.modifiers;
        let control = modifiers.control || (cfg!(target_os = "macos") && modifiers.platform);
        let chord = Chord::new(control, modifiers.shift, modifiers.alt, key);
        if let Err(reason) = Chord::parse(&chord.spec()) {
            self.status = reason;
            cx.notify();
            return true;
        }
        if self.confirm_shortcut_conflict(command, &chord, cx) {
            return true;
        }
        self.apply_shortcut(command, chord, cx);
        true
    }

    fn confirm_shortcut_conflict(&mut self, command: Command, chord: &Chord, cx: &mut Context<Self>) -> bool {
        let owners = self.keymap.owners_of(chord, command);
        if !owners.is_empty() {
            let names: Vec<&str> = owners.iter().map(|owner| owner.title()).collect();
            self.status = format!(
                "{} is used by {}. Replace it to give {} to {}, or keep it",
                chord.label(),
                names.join(", "),
                chord.label(),
                command.title()
            );
            self.pending_shortcut = Some((command, chord.clone()));
            cx.notify();
            return true;
        }
        false
    }

    fn apply_shortcut(&mut self, command: Command, chord: Chord, cx: &mut Context<Self>) {
        let displaced = self.keymap.rebind_taking(command, chord.clone());
        self.status = if displaced.is_empty() {
            format!("{} is now {}", command.title(), chord.label())
        } else {
            let names: Vec<&str> = displaced.iter().map(|owner| owner.title()).collect();
            format!(
                "{} is now {}; it was used by {}, which now has no shortcut",
                command.title(),
                chord.label(),
                names.join(", ")
            )
        };
        self.save_keymap();
        cx.notify();
    }

    pub(crate) fn replace_pending_shortcut(&mut self, cx: &mut Context<Self>) {
        if let Some((command, chord)) = self.pending_shortcut.take() {
            self.apply_shortcut(command, chord, cx);
        }
    }

    pub(crate) fn keep_existing_shortcut(&mut self, cx: &mut Context<Self>) {
        if self.pending_shortcut.take().is_some() {
            self.status = "Shortcut unchanged".into();
            cx.notify();
        }
    }

    pub(crate) fn remove_shortcut(&mut self, command: Command, cx: &mut Context<Self>) {
        self.pending_shortcut = None;
        self.keymap.unbind(command);
        self.status = format!("{} has no shortcut", command.title());
        self.save_keymap();
        cx.notify();
    }

    pub(crate) fn reset_shortcut(&mut self, command: Command, cx: &mut Context<Self>) {
        self.pending_shortcut = None;
        if let Some(chord) = bookie_gpui::keymap::Keymap::default().binding(command)
            && self.confirm_shortcut_conflict(command, chord, cx)
        {
            return;
        }
        self.keymap.reset(command);
        self.status = match self.keymap.binding(command) {
            Some(chord) => format!("{} is back to {}", command.title(), chord.label()),
            None => format!("{} has no default shortcut", command.title()),
        };
        self.save_keymap();
        cx.notify();
    }

    fn save_keymap(&mut self) {
        if cfg!(test) {
            return;
        }
        let Some(path) = bookie_app_services::config_io::xdg_config_path("gpui-keymap.json") else {
            return;
        };
        self.persist_keymap(&path);
    }

    fn persist_keymap(&mut self, path: &std::path::Path) {
        if let Err(error) =
            bookie_app_services::config_io::atomic_write_bytes(path, self.keymap.overrides_json().as_bytes())
        {
            tracing::warn!(%error, "could not save keyboard shortcuts");
            self.report_failure("save keyboard shortcuts", &error.to_string());
        }
    }

    pub(crate) fn keyboard_group(&self, view: Entity<Self>, theme: Theme) -> SettingGroup {
        let ignored = self.keymap_ignored.clone();
        let group = Command::ALL
            .into_iter()
            .fold(SettingGroup::new().title("Keyboard shortcuts"), |group, command| {
                let view = view.clone();
                let item = SettingItem::new(
                    command.title(),
                    SettingField::render(move |_, _, cx| {
                        let current = view.read(cx);
                        let recording = current.recording_shortcut == Some(command);
                        let bound = current.keymap.binding(command).cloned();
                        let is_default = bound == bookie_gpui::keymap::Keymap::default().binding(command).cloned();
                        let keys = bound.as_ref().map(Chord::label);
                        let (record, remove, reset) = (view.clone(), view.clone(), view.clone());
                        let pending = current
                            .pending_shortcut
                            .as_ref()
                            .filter(|(pending_command, _)| *pending_command == command)
                            .map(|(_, chord)| chord.label());
                        if let Some(label) = pending {
                            let (replace, keep) = (view.clone(), view.clone());
                            return div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap_2()
                                .child(
                                    div()
                                        .debug_selector(move || format!("shortcut-{}", command.name()))
                                        .min_w(gpui::px(bookie_gpui::theme::size::SHORTCUT_CHORD_WIDTH))
                                        .child(label),
                                )
                                .child(
                                    button(
                                        ButtonKind::Primary,
                                        ("replace-shortcut", command as usize),
                                        "Replace",
                                        theme,
                                    )
                                    .on_click(move |_, _, cx| {
                                        replace.update(cx, |this, cx| this.replace_pending_shortcut(cx))
                                    }),
                                )
                                .child(
                                    button(ButtonKind::Ghost, ("keep-shortcut", command as usize), "Keep", theme)
                                        .on_click(move |_, _, cx| {
                                            keep.update(cx, |this, cx| this.keep_existing_shortcut(cx))
                                        }),
                                );
                        }
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                div()
                                    .debug_selector(move || format!("shortcut-{}", command.name()))
                                    .min_w(gpui::px(bookie_gpui::theme::size::SHORTCUT_CHORD_WIDTH))
                                    .when(recording, |slot| slot.child("Press keys…"))
                                    .when(!recording && keys.is_none(), |slot| {
                                        slot.text_color(gpui::rgb(theme.muted_foreground)).child("None")
                                    })
                                    .when(!recording, |slot| slot.children(crate::surfaces::shortcut(keys, theme))),
                            )
                            .child(
                                button(
                                    ButtonKind::Ghost,
                                    ("record-shortcut", command as usize),
                                    "Record",
                                    theme,
                                )
                                .on_click(move |_, window, cx| {
                                    record.update(cx, |this, cx| this.start_recording_shortcut(command, window, cx));
                                }),
                            )
                            .child(if bound.is_some() {
                                button(
                                    ButtonKind::Ghost,
                                    ("remove-shortcut", command as usize),
                                    "Remove",
                                    theme,
                                )
                                .on_click(move |_, _, cx| {
                                    remove.update(cx, |this, cx| this.remove_shortcut(command, cx))
                                })
                            } else {
                                unavailable_button(
                                    ButtonKind::Ghost,
                                    ("remove-shortcut", command as usize),
                                    "Remove",
                                    "No shortcut to remove",
                                    theme,
                                )
                            })
                            .child(
                                div()
                                    .debug_selector(move || format!("shortcut-reset-{}", command.name()))
                                    .child(if is_default {
                                        unavailable_button(
                                            ButtonKind::Ghost,
                                            ("reset-shortcut", command as usize),
                                            "Reset",
                                            "Already the default",
                                            theme,
                                        )
                                    } else {
                                        button(ButtonKind::Ghost, ("reset-shortcut", command as usize), "Reset", theme)
                                            .on_click(move |_, _, cx| {
                                                reset.update(cx, |this, cx| this.reset_shortcut(command, cx))
                                            })
                                    }),
                            )
                    }),
                );
                group.item(item.layout(gpui::Axis::Vertical))
            });
        if ignored.is_empty() {
            return group;
        }
        group.item(SettingItem::new(
            "Ignored shortcuts",
            SettingField::render(move |_, _, _| {
                div()
                    .debug_selector(|| "shortcut-ignored".into())
                    .child(ignored.join("; "))
            }),
        ))
    }
}

#[cfg(test)]
mod tests {
    #[gpui::test]
    fn shortcut_persistence_failure_leaves_one_unread_error(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("gpui-keymap.json");
        std::fs::create_dir(&path).unwrap();
        view.update(cx, |view, _| {
            let count = view.notices.items.len();
            view.persist_keymap(&path);
            assert_eq!(view.notices.items.len(), count + 1);
            let notice = view.notices.items.first().unwrap();
            assert_eq!(notice.kind, crate::notifications::NoticeKind::Error);
            assert!(!notice.read);
            assert_eq!(notice.text, view.status);
        });
    }
}
