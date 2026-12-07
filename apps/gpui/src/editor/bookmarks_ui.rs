use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use bookie_app_services::editor_bookmarks::{BookmarkSet, EditSpan, MAX_BOOKMARKS, Toggled};
use bookie_gpui::keymap::Command;
use bookie_gpui::palette::Action;
use bookie_gpui::shell::Tab;
use bookie_gpui::theme::Theme;
use gpui::{App, Context, Entity, Hsla, Window, rgb};
use gpui_kit::component::RopeExt as _;
use gpui_kit::component::input::{
    EditorState, InputEdit, InputEditsEvent, LineDecoration, LineDecorationProvider, Position,
};

use crate::GridView;
use crate::ui_theme::ThemeExt as _;

const ICON: &str = "icons/bookmark.svg";

pub(crate) struct BookmarkState {
    set: Rc<RefCell<BookmarkSet>>,
}

struct GutterBookmarks(Rc<RefCell<BookmarkSet>>);

impl LineDecorationProvider for GutterBookmarks {
    fn line_decorations(&self, rows: Range<usize>, cx: &App) -> Vec<LineDecoration> {
        let color = Hsla::from(rgb(Theme::current(cx).info));
        let rows = row_number(rows.start)..row_number(rows.end);
        self.0
            .borrow()
            .within(rows)
            .map(|row| LineDecoration::new(row as usize).with_gutter_icon(ICON, color))
            .collect()
    }

    fn has_gutter_icons(&self) -> bool {
        true
    }
}

fn row_number(row: usize) -> u32 {
    u32::try_from(row).unwrap_or(u32::MAX)
}

fn edit_span(edit: &InputEdit) -> EditSpan {
    EditSpan {
        start_row: row_number(edit.start_position.row),
        start_column: row_number(edit.start_position.column),
        old_end_row: row_number(edit.old_end_position.row),
        old_end_column: row_number(edit.old_end_position.column),
        new_end_row: row_number(edit.new_end_position.row),
        new_end_column: row_number(edit.new_end_position.column),
    }
}

impl BookmarkState {
    pub(crate) fn install(input: &Entity<EditorState>, cx: &mut Context<GridView>) -> Self {
        let set = Rc::new(RefCell::new(BookmarkSet::default()));
        input.update(cx, |editor, cx| {
            editor.create_line_decorations_collection(Rc::new(GutterBookmarks(set.clone())), cx);
        });
        let tracked = set.clone();
        cx.subscribe(input, move |_, input, event: &InputEditsEvent, cx| {
            let mut set = tracked.borrow_mut();
            if set.is_empty() {
                return;
            }
            for (edit, _) in event.edits() {
                set.apply_edit(edit_span(edit));
            }
            drop(set);
            input.update(cx, |_, cx| cx.notify());
        })
        .detach();
        Self { set }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.set.borrow().is_empty()
    }
}

impl GridView {
    pub(crate) fn bookmark_actions(&self) -> Vec<Action> {
        let in_editor = matches!(self.tabs.current(), Tab::Query);
        let has_marks = in_editor && !self.bookmarks.is_empty();
        vec![
            command_action(Command::ToggleBookmark, in_editor),
            command_action(Command::NextBookmark, has_marks),
            command_action(Command::PreviousBookmark, has_marks),
            Action {
                id: "clear-bookmarks",
                label: "Clear bookmarks".to_string(),
                enabled: has_marks,
            },
        ]
    }

    pub(crate) fn toggle_bookmark(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.tabs.current(), Tab::Query) {
            return;
        }
        self.prune_bookmarks(cx);
        let line = self.sql_input(cx).read(cx).cursor_position().line;
        let toggled = self.bookmarks.set.borrow_mut().toggle(line);
        self.status = match toggled {
            Toggled::Added => format!("Bookmarked line {}", line + 1),
            Toggled::Removed => format!("Removed the bookmark on line {}", line + 1),
            Toggled::Full => format!("Bookmark limit reached; clear some bookmarks first ({MAX_BOOKMARKS} at most)"),
        };
        self.redraw_bookmarks(cx);
    }

    pub(crate) fn jump_bookmark(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.tabs.current(), Tab::Query) {
            return;
        }
        self.prune_bookmarks(cx);
        let from = self.sql_input(cx).read(cx).cursor_position().line;
        let target = self.bookmarks.set.borrow().step(from, forward);
        let Some(line) = target else {
            self.status = if self.bookmarks.is_empty() {
                "This query has no bookmarks".into()
            } else {
                "The only bookmark is on this line".into()
            };
            cx.notify();
            return;
        };
        self.sql_input(cx).update(cx, |editor, cx| {
            editor.set_cursor_position(Position::new(line, 0), window, cx)
        });
        self.status = format!("Bookmark on line {}", line + 1);
        cx.notify();
    }

    pub(crate) fn clear_bookmarks(&mut self, cx: &mut Context<Self>) {
        self.bookmarks.set.borrow_mut().clear();
        self.status = "Cleared the bookmarks".into();
        self.redraw_bookmarks(cx);
    }

    pub(crate) fn forget_bookmarks(&mut self) {
        self.bookmarks.set.borrow_mut().clear();
    }

    pub(crate) fn restore_bookmarks(&mut self, lines: &[u32], cx: &mut Context<Self>) {
        *self.bookmarks.set.borrow_mut() = BookmarkSet::restore(lines, self.editor_line_count(cx));
        self.redraw_bookmarks(cx);
    }

    pub(crate) fn bookmarked_lines(&self, cx: &App) -> Vec<u32> {
        let mut set = self.bookmarks.set.borrow().clone();
        set.retain_below(self.editor_line_count(cx));
        set.to_lines()
    }

    fn prune_bookmarks(&mut self, cx: &App) {
        let line_count = self.editor_line_count(cx);
        self.bookmarks.set.borrow_mut().retain_below(line_count);
    }

    fn editor_line_count(&self, cx: &App) -> u32 {
        u32::try_from(self.sql_input(cx).read(cx).text().lines_len()).unwrap_or(u32::MAX)
    }

    fn redraw_bookmarks(&mut self, cx: &mut Context<Self>) {
        self.sql_input(cx).update(cx, |_, cx| cx.notify());
        cx.notify();
    }
}

fn command_action(command: Command, enabled: bool) -> Action {
    Action {
        id: command.name(),
        label: command.title().to_string(),
        enabled,
    }
}

#[cfg(test)]
#[path = "bookmarks_ui_tests.rs"]
mod tests;
