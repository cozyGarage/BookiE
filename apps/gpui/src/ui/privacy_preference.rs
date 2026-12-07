use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::Context;

use crate::GridView;

const POLL_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(crate) struct PrivacyPreference {
    path: Option<PathBuf>,
    revision: u64,
    saving: bool,
    keep_masked: bool,
}

impl PrivacyPreference {
    pub(crate) fn read(path: &Path) -> io::Result<Option<bool>> {
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        file.take(17).read_to_end(&mut bytes)?;
        if bytes.len() > 16 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid privacy setting size",
            ));
        }
        serde_json::from_slice::<bool>(&bytes)
            .map(Some)
            .map_err(io::Error::other)
    }

    pub(crate) fn initial(path: &Path) -> bool {
        match Self::read(path) {
            Ok(mode) => mode.unwrap_or_default(),
            Err(error) => {
                tracing::warn!(%error, "could not read the privacy setting");
                true
            }
        }
    }

    fn poll_revision(&self) -> Option<u64> {
        (!self.saving && !self.keep_masked).then_some(self.revision)
    }
}

impl GridView {
    pub(crate) fn watch_privacy(&mut self, path: PathBuf, initial: bool, cx: &mut Context<Self>) {
        self.privacy_preference.path = Some(path.clone());
        self.privacy_mode = initial;
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(POLL_INTERVAL).await;
                let Ok(revision) = view.update(cx, |view, _| view.privacy_preference.poll_revision()) else {
                    break;
                };
                let Some(revision) = revision else {
                    continue;
                };
                let read_path = path.clone();
                let read = cx
                    .background_executor()
                    .spawn(async move { PrivacyPreference::read(&read_path) })
                    .await;
                if view
                    .update(cx, |view, cx| view.apply_privacy_read(revision, read, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn apply_privacy_read(&mut self, revision: u64, read: io::Result<Option<bool>>, cx: &mut Context<Self>) {
        if self.privacy_preference.poll_revision() != Some(revision) {
            return;
        }
        if let Some(enabled) = read.unwrap_or(Some(true)) {
            self.apply_privacy_mode(enabled, cx);
        }
    }

    fn apply_privacy_mode(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.privacy_mode == enabled {
            return;
        }
        self.privacy_mode = enabled;
        if enabled && self.structure.info_private {
            self.structure.info = None;
            self.structure.info_private = false;
        }
        self.refresh_sql_diagnostic(cx);
        cx.notify();
    }

    pub(crate) fn toggle_privacy(&mut self, cx: &mut Context<Self>) {
        if self.privacy_preference.saving {
            return;
        }
        let enabled = !self.privacy_mode;
        let Some(path) = self.privacy_preference.path.clone() else {
            self.apply_privacy_mode(enabled, cx);
            return;
        };
        if enabled {
            self.apply_privacy_mode(true, cx);
        }
        self.privacy_preference.saving = true;
        self.privacy_preference.revision = self.privacy_preference.revision.wrapping_add(1);
        cx.spawn(async move |view, cx| {
            let saved = cx
                .background_executor()
                .spawn(async move { bookie_app_services::config_io::atomic_write_json(&path, &enabled) })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.privacy_preference.saving = false;
                view.privacy_preference.keep_masked = saved.is_err();
                match saved {
                    Ok(()) => view.apply_privacy_mode(enabled, cx),
                    Err(error) => {
                        tracing::warn!(%error, "could not save the privacy setting");
                        view.report_failure("save the privacy setting", &error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn privacy_toggle_persists_and_observes_another_instances_change(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("privacy.json");
        let (view, cx) = crate::ui_tests::open(cx);
        view.update(cx, |view, cx| {
            view.watch_privacy(path.clone(), PrivacyPreference::initial(&path), cx)
        });
        cx.run_until_parked();
        assert_eq!(PrivacyPreference::read(&path).unwrap(), None);

        cx.simulate_keystrokes("ctrl-shift-f12");
        cx.run_until_parked();
        assert!(PrivacyPreference::initial(&path));
        assert!(view.read_with(cx, |view, _| view.privacy_mode));

        bookie_app_services::config_io::atomic_write_json(&path, &false).unwrap();
        cx.executor().advance_clock(POLL_INTERVAL);
        cx.run_until_parked();
        assert!(!view.read_with(cx, |view, _| view.privacy_mode));
        assert!(!PrivacyPreference::initial(&path));
    }

    #[gpui::test]
    fn privacy_menu_click_toggles_the_mode_and_the_checkmark(cx: &mut TestAppContext) {
        use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};

        let (view, cx) = crate::ui_tests::open(cx);
        let trigger = cx.debug_bounds("more").expect("overflow menu").center();
        cx.simulate_click(trigger, Default::default());
        cx.run_until_parked();
        let choice = cx.update(|window, cx| {
            window.render_frame(cx);
            window.find_by_label("Privacy mode").bounds()
        });
        cx.simulate_click(choice.center(), Default::default());
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert!(view.privacy_mode);
            let groups = crate::menus::command_groups(view, crate::menus::OVERFLOW_GROUPS, cx);
            let entry = groups
                .iter()
                .flatten()
                .find(|entry| entry.id == "toggle-privacy")
                .unwrap();
            assert!(entry.checked);
        });
    }

    #[gpui::test]
    fn failed_privacy_write_does_not_unmask_the_window(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("privacy.json");
        std::fs::create_dir(&path).unwrap();
        let (view, cx) = crate::ui_tests::open(cx);
        view.update(cx, |view, cx| {
            view.watch_privacy(path.clone(), PrivacyPreference::initial(&path), cx)
        });
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, _| view.privacy_mode));

        cx.simulate_keystrokes("ctrl-shift-f12");
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, _| view.privacy_mode));
        assert!(view.read_with(cx, |view, _| view.privacy_preference.keep_masked));
    }
}
