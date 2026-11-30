use gpui::{Context, Entity};

use crate::GridView;
use crate::surfaces::{ButtonKind, button};
use crate::text_input::TextInput;

#[derive(Clone, Copy)]
pub(crate) enum PathPick {
    OpenFile {
        label: &'static str,
        extensions: &'static [&'static str],
    },
    SaveFile {
        name: &'static str,
    },
    Folder,
}

pub(crate) fn browse_button(id: &'static str, theme: bookie_gpui::theme::Theme) -> crate::surfaces::Button {
    button(ButtonKind::Ghost, id, "Browse…", theme)
}

pub(crate) fn browse_into(input: Entity<TextInput>, pick: PathPick, cx: &mut Context<GridView>) {
    cx.spawn(async move |this, cx| {
        let dialog = rfd::AsyncFileDialog::new();
        let chosen = match pick {
            PathPick::OpenFile { label, extensions } => dialog.add_filter(label, extensions).pick_file().await,
            PathPick::SaveFile { name } => dialog.set_file_name(name).save_file().await,
            PathPick::Folder => dialog.pick_folder().await,
        };
        let Some(path) = chosen.map(|file| file.path().display().to_string()) else {
            return;
        };
        this.update(cx, |_, cx| {
            input.update(cx, |input, cx| input.set_content(&path, cx));
            cx.notify();
        })
        .ok();
    })
    .detach();
}
