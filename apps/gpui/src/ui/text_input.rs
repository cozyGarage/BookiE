use bookie_gpui::theme::Tokens as _;
use bookie_gpui::theme::size;
use std::borrow::Cow;
use std::ops::Range;

use crate::ui_theme::ThemeExt;
use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity, EntityInputHandler,
    EventEmitter, FocusHandle, Focusable, GlobalElementId, KeyBinding, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, Role, ShapedLine, SharedString, StatefulInteractiveElement,
    Style, TextRun, UTF16Selection, UnderlineStyle, Window, actions, div, fill, point, prelude::*, px, relative, rgb,
    size,
};
use unicode_segmentation::*;

#[cfg(test)]
use gpui_kit::TestSupportExt;

fn single_line_text(text: &str) -> Cow<'_, str> {
    if text.contains('\n') {
        return Cow::Owned(text.replace('\n', " "));
    }
    Cow::Borrowed(text)
}

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        SelectHome,
        SelectEnd,
        Paste,
        Cut,
        Copy,
        Submit,
        Cancel,
        FocusNext,
        FocusPrevious,
        Complete,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        DeleteWordLeft,
        DeleteWordRight,
        Undo,
        Redo,
    ]
);

const UNDO_DEPTH: usize = 100;

#[derive(Clone)]
struct Snapshot {
    content: SharedString,
    selected_range: Range<usize>,
}

pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    accessibility_label: Option<SharedString>,
    text_align: gpui::TextAlign,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
    masked: bool,
    compact: bool,
    completions: Vec<String>,
    scroll_x: Pixels,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    typing_run: bool,
}

fn compute_x_offset(align: gpui::TextAlign, bounds: Bounds<Pixels>, line_width: Pixels) -> Pixels {
    if align == gpui::TextAlign::Right && bounds.size.width > line_width {
        bounds.size.width - line_width
    } else {
        px(0.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputEvent {
    Changed,
    Submit,
    Cancel,
}

impl EventEmitter<InputEvent> for TextInput {}

pub fn bind_keys(cx: &mut App) {
    gpui_kit::init(cx);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, Some("TextInput")),
        KeyBinding::new("delete", Delete, Some("TextInput")),
        KeyBinding::new("left", Left, Some("TextInput")),
        KeyBinding::new("right", Right, Some("TextInput")),
        KeyBinding::new("shift-left", SelectLeft, Some("TextInput")),
        KeyBinding::new("shift-right", SelectRight, Some("TextInput")),
        KeyBinding::new("ctrl-a", SelectAll, Some("TextInput")),
        KeyBinding::new("ctrl-v", Paste, Some("TextInput")),
        KeyBinding::new("ctrl-c", Copy, Some("TextInput")),
        KeyBinding::new("ctrl-x", Cut, Some("TextInput")),
        KeyBinding::new("home", Home, Some("TextInput")),
        KeyBinding::new("end", End, Some("TextInput")),
        KeyBinding::new("shift-home", SelectHome, Some("TextInput")),
        KeyBinding::new("shift-end", SelectEnd, Some("TextInput")),
        KeyBinding::new("enter", Submit, Some("TextInput")),
        KeyBinding::new("escape", Cancel, Some("TextInput")),
        KeyBinding::new("tab", FocusNext, Some("TextInput")),
        KeyBinding::new("shift-tab", FocusPrevious, Some("TextInput")),
        KeyBinding::new("ctrl-space", Complete, Some("TextInput")),
        KeyBinding::new("ctrl-z", Undo, Some("TextInput")),
        KeyBinding::new("ctrl-shift-z", Redo, Some("TextInput")),
        KeyBinding::new("ctrl-y", Redo, Some("TextInput")),
        KeyBinding::new("ctrl-enter", gpui::NoAction, Some("Input")),
    ]);
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("alt-left", WordLeft, Some("TextInput")),
            KeyBinding::new("alt-right", WordRight, Some("TextInput")),
            KeyBinding::new("alt-shift-left", SelectWordLeft, Some("TextInput")),
            KeyBinding::new("alt-shift-right", SelectWordRight, Some("TextInput")),
            KeyBinding::new("alt-backspace", DeleteWordLeft, Some("TextInput")),
            KeyBinding::new("alt-delete", DeleteWordRight, Some("TextInput")),
            KeyBinding::new("cmd-z", Undo, Some("TextInput")),
            KeyBinding::new("cmd-shift-z", Redo, Some("TextInput")),
            KeyBinding::new("cmd-a", SelectAll, Some("TextInput")),
            KeyBinding::new("cmd-v", Paste, Some("TextInput")),
            KeyBinding::new("cmd-c", Copy, Some("TextInput")),
            KeyBinding::new("cmd-x", Cut, Some("TextInput")),
        ]);
    } else {
        cx.bind_keys([
            KeyBinding::new("ctrl-left", WordLeft, Some("TextInput")),
            KeyBinding::new("ctrl-right", WordRight, Some("TextInput")),
            KeyBinding::new("ctrl-shift-left", SelectWordLeft, Some("TextInput")),
            KeyBinding::new("ctrl-shift-right", SelectWordRight, Some("TextInput")),
            KeyBinding::new("ctrl-backspace", DeleteWordLeft, Some("TextInput")),
            KeyBinding::new("ctrl-delete", DeleteWordRight, Some("TextInput")),
        ]);
    }
}

impl TextInput {
    #[cfg(test)]
    pub fn placeholder(&self) -> &str {
        &self.placeholder
    }

    pub fn set_placeholder(&mut self, placeholder: &str, cx: &mut Context<Self>) {
        if self.placeholder.as_ref() == placeholder {
            return;
        }
        self.placeholder = placeholder.to_string().into();
        cx.notify();
    }

    pub fn new(placeholder: &str, cx: &mut Context<Self>) -> Self {
        TextInput {
            focus_handle: cx.focus_handle().tab_stop(true),
            content: "".into(),
            placeholder: placeholder.to_string().into(),
            accessibility_label: None,
            text_align: gpui::TextAlign::Left,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            is_selecting: false,
            masked: false,
            compact: false,
            completions: Vec::new(),
            scroll_x: px(0.0),
            undo: Vec::new(),
            redo: Vec::new(),
            typing_run: false,
        }
    }

    pub fn masked(mut self) -> Self {
        self.masked = true;
        self
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    pub fn set_accessibility_label(&mut self, label: &str, cx: &mut Context<Self>) {
        if self.accessibility_label.as_deref() == Some(label) {
            return;
        }
        self.accessibility_label = Some(label.into());
        cx.notify();
    }

    fn shown(&self) -> SharedString {
        if self.masked {
            "*".repeat(self.content.len()).into()
        } else {
            self.content.clone()
        }
    }

    fn char_index(&self, index: usize) -> usize {
        let mut index = index.min(self.content.len());
        while !self.content.is_char_boundary(index) {
            index -= 1;
        }
        index
    }

    pub fn compact(mut self) -> Self {
        self.compact = true;
        self
    }

    pub fn set_text_align(&mut self, text_align: gpui::TextAlign, cx: &mut Context<Self>) {
        if self.text_align != text_align {
            self.text_align = text_align;
            cx.notify();
        }
    }

    #[cfg(test)]
    pub fn focus_handle_for_tests(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    pub fn content(&self) -> &str {
        &self.content
    }

    fn replace_content(&mut self, text: &str) {
        self.undo.clear();
        self.redo.clear();
        self.typing_run = false;
        self.content = single_line_text(text).into_owned().into();
        self.selected_range = self.content.len()..self.content.len();
        self.selection_reversed = false;
        self.marked_range = None;
    }

    pub fn set_content(&mut self, text: &str, cx: &mut Context<Self>) {
        self.replace_content(text);
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    pub fn set_content_quiet(&mut self, text: &str, cx: &mut Context<Self>) {
        self.replace_content(text);
        cx.notify();
    }

    pub fn set_completions(&mut self, names: Vec<String>) {
        self.completions = names;
    }

    fn complete(&mut self, _: &Complete, _: &mut Window, cx: &mut Context<Self>) {
        let cursor = self.cursor_offset();
        let Some((range, text)) = complete_word(&self.content, cursor, &self.completions) else {
            return;
        };
        self.record_edit(false);
        let mut content = self.content.to_string();
        content.replace_range(range.clone(), &text);
        self.content = content.into();
        self.marked_range = None;
        self.selection_reversed = false;
        self.selected_range = range.start + text.len()..range.start + text.len();
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            content: self.content.clone(),
            selected_range: self.selected_range.clone(),
        }
    }

    fn record_edit(&mut self, typing: bool) {
        if self.masked {
            return;
        }
        if !(typing && self.typing_run) {
            self.undo.push(self.snapshot());
            if self.undo.len() > UNDO_DEPTH {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.typing_run = typing;
    }

    fn restore(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        self.content = snapshot.content;
        self.selected_range = snapshot.selected_range;
        self.selection_reversed = false;
        self.marked_range = None;
        self.typing_run = false;
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range.is_some() {
            return;
        }
        if let Some(snapshot) = self.undo.pop() {
            self.redo.push(self.snapshot());
            self.restore(snapshot, cx);
        }
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range.is_some() {
            return;
        }
        if let Some(snapshot) = self.redo.pop() {
            self.undo.push(self.snapshot());
            self.restore(snapshot, cx);
        }
    }

    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.previous_word_start(self.cursor_offset()), cx);
    }

    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.next_word_end(self.cursor_offset()), cx);
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_word_start(self.cursor_offset()), cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_word_end(self.cursor_offset()), cx);
    }

    fn delete_word_left(&mut self, _: &DeleteWordLeft, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.previous_word_start(self.cursor_offset()), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete_word_right(&mut self, _: &DeleteWordRight, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.next_word_end(self.cursor_offset()), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn previous_word_start(&self, offset: usize) -> usize {
        if self.masked {
            return 0;
        }
        previous_word_start(&self.content, offset)
    }

    fn next_word_end(&self, offset: usize) -> usize {
        if self.masked {
            return self.content.len();
        }
        next_word_end(&self.content, offset)
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(InputEvent::Submit);
    }

    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(InputEvent::Cancel);
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx)
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), cx);
        } else {
            self.move_to(self.selected_range.end, cx)
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx)
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), cx);
    }

    fn select_home(&mut self, _: &SelectHome, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(0, cx);
    }

    fn select_end(&mut self, _: &SelectEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.content.len(), cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.previous_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.next_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let index = self.index_for_mouse_position(event.position);
        if event.click_count >= 3 || (event.click_count == 2 && self.masked) {
            self.is_selecting = false;
            self.selection_reversed = false;
            self.selected_range = 0..self.content.len();
            cx.notify();
            return;
        }
        if event.click_count == 2 {
            self.is_selecting = false;
            self.selection_reversed = false;
            self.selected_range = word_at(&self.content, index);
            cx.notify();
            return;
        }
        self.is_selecting = true;

        if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        } else {
            self.move_to(self.index_for_mouse_position(event.position), cx)
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.masked && !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }
    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.masked && !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.typing_run = false;
        self.selected_range = offset..offset;
        cx.notify()
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }

        let (Some(bounds), Some(line)) = (self.last_bounds.as_ref(), self.last_layout.as_ref()) else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        let x_offset = self.text_origin(*bounds, line.width);
        let rel_x = (position.x - bounds.left() - x_offset).max(px(0.0));
        self.char_index(line.closest_index_for_x(rel_x))
    }

    fn text_origin(&self, bounds: Bounds<Pixels>, line_width: Pixels) -> Pixels {
        compute_x_offset(self.text_align, bounds, line_width) - self.scroll_x
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.typing_run = false;
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        cx.notify()
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;

        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }

        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;

        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }

        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(&self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new_text = single_line_text(new_text);
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        if range.is_empty() && new_text.is_empty() && self.marked_range.is_none() {
            return;
        }
        let typing = range.is_empty() && new_text.graphemes(true).count() == 1 && !new_text.trim().is_empty();
        if self.marked_range.is_none() {
            self.record_edit(typing);
        }

        self.content =
            (self.content[0..range.start].to_owned() + new_text.as_ref() + &self.content[range.end..]).into();
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.marked_range.take();
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new_text = single_line_text(new_text);
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        if self.marked_range.is_none() {
            self.record_edit(false);
        }

        self.content =
            (self.content[0..range.start].to_owned() + new_text.as_ref() + &self.content[range.end..]).into();
        if !new_text.is_empty() {
            self.marked_range = Some(range.start..range.start + new_text.len());
        } else {
            self.marked_range = None;
        }
        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|selection| {
                let start = self.offset_to_utf16(range.start);
                self.range_from_utf16(&(start + selection.start..start + selection.end))
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());

        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let last_layout = self.last_layout.as_ref()?;
        let x_offset = self.text_origin(bounds, last_layout.width);
        let range = self.range_from_utf16(&range_utf16);
        Some(Bounds::from_corners(
            point(
                bounds.left() + x_offset + last_layout.x_for_index(range.start),
                bounds.top(),
            ),
            point(
                bounds.left() + x_offset + last_layout.x_for_index(range.end),
                bounds.bottom(),
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        if self.content.is_empty() {
            return Some(0);
        }
        let last_bounds = *self.last_bounds.as_ref()?;
        let line_point = last_bounds.localize(&point)?;
        let last_layout = self.last_layout.as_ref()?;
        let x_offset = self.text_origin(last_bounds, last_layout.width);
        let rel_x = (line_point.x - x_offset).max(px(0.0));
        let utf8_index = self.char_index(last_layout.index_for_x(rel_x)?);
        Some(self.offset_to_utf16(utf8_index))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    line: Option<ShapedLine>,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let content = input.shown();
        let selected_range = input.selected_range.clone();
        let cursor = input.cursor_offset();
        let style = window.text_style();

        let (display_text, text_color) = if content.is_empty() {
            (
                input.placeholder.clone(),
                gpui::Hsla::from(rgb(bookie_gpui::theme::Theme::current(cx).muted_foreground)),
            )
        } else {
            (content, style.color)
        };

        let runs = build_text_runs(
            display_text.len(),
            input.marked_range.as_ref(),
            style.font(),
            text_color,
        );
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window.text_system().shape_line(display_text, font_size, &runs, None);

        let scroll = scroll_to_show(input.scroll_x, line.x_for_index(cursor), line.width, bounds.size.width);
        let x_offset = compute_x_offset(input.text_align, bounds, line.width) - scroll;
        let theme = bookie_gpui::theme::Theme::current(cx);
        let (selection, cursor) = compute_selection_and_cursor(&selected_range, cursor, bounds, x_offset, &line, theme);
        self.input.update(cx, |input, _| input.scroll_x = scroll);
        PrepaintState {
            line: Some(line),
            cursor,
            selection,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(&focus_handle, ElementInputHandler::new(bounds, self.input.clone()), cx);
        if let Some(selection) = prepaint.selection.take() {
            window.paint_quad(selection)
        }
        let Some(line) = prepaint.line.take() else {
            return;
        };
        let x_offset = self.input.read(cx).text_origin(bounds, line.width);
        line.paint(
            point(bounds.origin.x + x_offset, bounds.origin.y),
            window.line_height(),
            gpui::TextAlign::Left,
            None,
            window,
            cx,
        )
        .ok();

        if focus_handle.is_focused(window)
            && let Some(cursor) = prepaint.cursor.take()
        {
            window.paint_quad(cursor);
        }

        self.input.update(cx, |input, _cx| {
            input.last_layout = Some(line);
            input.last_bounds = Some(bounds);
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = bookie_gpui::theme::Theme::current(cx);
        let focused = self.focus_handle.is_focused(window);
        let label = self
            .accessibility_label
            .clone()
            .unwrap_or_else(|| self.placeholder.clone());
        let root = div()
            .id(("text-input", cx.entity().entity_id()))
            .role(if self.masked {
                Role::PasswordInput
            } else {
                Role::TextInput
            })
            .when(!label.is_empty(), |root| root.aria_label(label))
            .when(!self.placeholder.is_empty(), |root| {
                root.aria_placeholder(self.placeholder.clone())
            })
            .when(!self.masked, |root| root.aria_value(self.content.clone()))
            .flex()
            .key_context("TextInput")
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::complete))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::delete_word_left))
            .on_action(cx.listener(Self::delete_word_right))
            .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPrevious, window, cx| window.focus_prev(cx))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .bg(rgb(theme.background))
            .text_color(rgb(theme.foreground))
            .line_height(px(size::COMPACT_CONTROL))
            .text_size(px(size::TEXT))
            .when(self.compact, |root| {
                root.caption().line_height(px(size::COMPACT_CONTROL))
            })
            .child({
                let frame = div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .bg(rgb(theme.background))
                    .rounded(px(size::CONTROL_RADIUS))
                    .border_1()
                    .border_color(rgb(if focused { theme.focus_ring } else { theme.border }));
                let frame = if self.compact {
                    frame.flex().items_center()
                } else {
                    frame.h(px(size::FORM_CONTROL)).p(px(size::XS))
                };
                frame.child(TextElement { input: cx.entity() })
            });
        #[cfg(test)]
        let root = root.test_support();
        root
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn build_text_runs(
    display_text_len: usize,
    marked_range: Option<&Range<usize>>,
    font: gpui::Font,
    color: gpui::Hsla,
) -> Vec<TextRun> {
    let run = TextRun {
        len: display_text_len,
        font,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    if let Some(marked_range) = marked_range {
        vec![
            TextRun {
                len: marked_range.start,
                ..run.clone()
            },
            TextRun {
                len: marked_range.end - marked_range.start,
                underline: Some(UnderlineStyle {
                    color: Some(run.color),
                    thickness: px(size::HAIRLINE),
                    wavy: false,
                }),
                ..run.clone()
            },
            TextRun {
                len: display_text_len - marked_range.end,
                ..run
            },
        ]
        .into_iter()
        .filter(|run| run.len > 0)
        .collect()
    } else {
        vec![run]
    }
}

fn scroll_to_show(scroll: Pixels, cursor_x: Pixels, line_width: Pixels, view_width: Pixels) -> Pixels {
    if line_width <= view_width {
        return px(0.0);
    }
    let caret = px(size::OPTICAL);
    let scroll = if cursor_x < scroll {
        cursor_x
    } else if cursor_x + caret > scroll + view_width {
        cursor_x + caret - view_width
    } else {
        scroll
    };
    scroll.clamp(px(0.0), line_width + caret - view_width)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Word,
    Space,
    Other,
}

fn char_class(c: char) -> CharClass {
    if c.is_alphanumeric() || c == '_' {
        CharClass::Word
    } else if c.is_whitespace() {
        CharClass::Space
    } else {
        CharClass::Other
    }
}

fn runs(content: &str) -> Vec<(Range<usize>, CharClass)> {
    let mut runs: Vec<(Range<usize>, CharClass)> = Vec::new();
    for (index, c) in content.char_indices() {
        let class = char_class(c);
        match runs.last_mut() {
            Some((range, last)) if *last == class && class != CharClass::Other => range.end = index + c.len_utf8(),
            _ => runs.push((index..index + c.len_utf8(), class)),
        }
    }
    runs
}

fn previous_word_start(content: &str, offset: usize) -> usize {
    runs(content)
        .into_iter()
        .rev()
        .find(|(range, class)| *class == CharClass::Word && range.start < offset)
        .map_or(0, |(range, _)| range.start)
}

fn next_word_end(content: &str, offset: usize) -> usize {
    runs(content)
        .into_iter()
        .find(|(range, class)| *class == CharClass::Word && range.end > offset)
        .map_or(content.len(), |(range, _)| range.end)
}

fn word_at(content: &str, offset: usize) -> Range<usize> {
    let runs = runs(content);
    runs.iter()
        .find(|(range, _)| range.contains(&offset))
        .or_else(|| runs.last().filter(|(range, _)| range.end == offset))
        .map_or(offset..offset, |(range, _)| range.clone())
}

fn compute_selection_and_cursor(
    selected_range: &Range<usize>,
    cursor: usize,
    bounds: Bounds<Pixels>,
    x_offset: Pixels,
    line: &ShapedLine,
    theme: bookie_gpui::theme::Theme,
) -> (Option<PaintQuad>, Option<PaintQuad>) {
    if selected_range.is_empty() {
        let cursor_pos = line.x_for_index(cursor);
        (
            None,
            Some(fill(
                Bounds::new(
                    point(bounds.left() + x_offset + cursor_pos, bounds.top()),
                    size(px(size::OPTICAL), bounds.bottom() - bounds.top()),
                ),
                rgb(theme.foreground),
            )),
        )
    } else {
        (
            Some(fill(
                Bounds::from_corners(
                    point(
                        bounds.left() + x_offset + line.x_for_index(selected_range.start),
                        bounds.top(),
                    ),
                    point(
                        bounds.left() + x_offset + line.x_for_index(selected_range.end),
                        bounds.bottom(),
                    ),
                ),
                gpui::Hsla::from(rgb(theme.focus_ring)).opacity(crate::ui_theme::OVERLAY_ALPHA),
            )),
            None,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_x_offset_right_aligns_when_bounds_exceed_line_width() {
        let bounds = Bounds::new(point(px(10.0), px(10.0)), size(px(100.0), px(20.0)));
        assert_eq!(compute_x_offset(gpui::TextAlign::Right, bounds, px(40.0)), px(60.0));
        assert_eq!(compute_x_offset(gpui::TextAlign::Right, bounds, px(120.0)), px(0.0));
        assert_eq!(compute_x_offset(gpui::TextAlign::Left, bounds, px(40.0)), px(0.0));
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$' | '"' | '`')
}

fn complete_word(content: &str, cursor: usize, names: &[String]) -> Option<(Range<usize>, String)> {
    let before = content.get(..cursor)?;
    let start = before
        .rfind(|c: char| !is_word_char(c))
        .map_or(0, |i| i + before[i..].chars().next().map_or(1, char::len_utf8));
    if before[..start].matches('\'').count() % 2 == 1 {
        return None;
    }
    let end = cursor
        + content[cursor..]
            .find(|c: char| !is_word_char(c))
            .unwrap_or(content.len() - cursor);
    let word = &before[start..];
    let bare = word.trim_start_matches(['"', '`']).to_lowercase();
    if bare.is_empty() {
        return None;
    }
    let matches: Vec<&String> = names
        .iter()
        .filter(|name| name.trim_matches(['"', '`']).to_lowercase().starts_with(&bare))
        .collect();
    let first = matches.first()?;
    let mut common = first.to_string();
    for name in &matches[1..] {
        let shared = common
            .chars()
            .zip(name.chars())
            .take_while(|(a, b)| a.to_lowercase().eq(b.to_lowercase()))
            .count();
        common = common.chars().take(shared).collect();
    }
    (common.chars().count() > word.chars().count() || matches.len() == 1 && common != word)
        .then_some((start..end, common))
}

#[cfg(test)]
mod completion_tests {
    use super::complete_word;

    fn names() -> Vec<String> {
        ["customer", "created_at", "total", "\"Order Id\""]
            .map(String::from)
            .to_vec()
    }

    #[test]
    fn a_unique_prefix_completes_to_the_whole_name() {
        let (range, text) = complete_word("status = 1 AND tot", 18, &names()).expect("match");
        assert_eq!((range, text.as_str()), (15..18, "total"));
    }

    #[test]
    fn matches_complete_to_their_common_prefix_or_the_single_match() {
        assert!(
            complete_word("c", 1, &names()).is_none(),
            "customer and created_at share only c"
        );
        let found = complete_word("cr", 2, &names()).expect("one");
        assert_eq!(found.1, "created_at");
    }

    #[test]
    fn a_quoted_name_is_matched_and_kept_quoted() {
        let (range, text) = complete_word("\"Ord", 4, &names()).expect("quoted");
        assert_eq!((range, text.as_str()), (0..4, "\"Order Id\""));
    }

    #[test]
    fn completing_mid_word_replaces_the_whole_word() {
        let (range, text) = complete_word("cust omer", 4, &names()).expect("mid word");
        assert_eq!((range, text.as_str()), (0..4, "customer"));
        let (range, text) = complete_word("tot_x", 3, &names()).expect("tail");
        assert_eq!((range, text.as_str()), (0..5, "total"));
    }

    #[test]
    fn nothing_is_completed_inside_a_string_literal() {
        assert!(complete_word("status = 'tot", 13, &names()).is_none());
        assert!(complete_word("name = 'it''s' AND tot", 22, &names()).is_some());
    }

    #[test]
    fn nothing_matching_or_no_word_changes_nothing() {
        assert!(complete_word("zzz", 3, &names()).is_none());
        assert!(complete_word("a = ", 4, &names()).is_none());
        assert!(complete_word("customer", 8, &names()).is_none(), "already complete");
    }
}

#[cfg(test)]
mod editing_tests {
    use gpui::{Entity, Modifiers, MouseButton, MouseDownEvent, TestAppContext, VisualTestContext, div, px};

    use super::*;

    struct Host(Entity<TextInput>);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(160.0)).child(self.0.clone())
        }
    }

    struct TwoInputs(Entity<TextInput>, Entity<TextInput>);

    impl Render for TwoInputs {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().child(self.0.clone()).child(self.1.clone())
        }
    }

    fn host(cx: &mut TestAppContext, masked: bool) -> (Entity<TextInput>, &mut VisualTestContext) {
        cx.update(bind_keys);
        let (host, cx) = cx.add_window_view(|_, cx| {
            Host(cx.new(|cx| {
                let input = TextInput::new("", cx);
                if masked { input.masked() } else { input }
            }))
        });
        let input = host.read_with(cx, |host, _| host.0.clone());
        cx.update(|window, cx| window.focus(&input.focus_handle(cx), cx));
        cx.run_until_parked();
        (input, cx)
    }

    fn two_inputs(cx: &mut TestAppContext) -> ((Entity<TextInput>, Entity<TextInput>), &mut VisualTestContext) {
        let (host, cx) = cx.add_window_view(|_, cx| {
            TwoInputs(
                cx.new(|cx| TextInput::new("Search value", cx)),
                cx.new(|cx| TextInput::new("Password", cx).masked()),
            )
        });
        let inputs = host.read_with(cx, |host, _| (host.0.clone(), host.1.clone()));
        (inputs, cx)
    }

    fn by_word(keys: &str) -> String {
        let modifier = if cfg!(target_os = "macos") { "alt" } else { "ctrl" };
        keys.split(' ')
            .map(|key| format!("{modifier}-{key}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn text(input: &Entity<TextInput>, cx: &mut VisualTestContext) -> String {
        input.read_with(cx, |input, _| input.content().to_owned())
    }

    #[test]
    fn words_are_found_across_punctuation_and_spaces() {
        let sql = "select name from public.users";
        assert_eq!(previous_word_start(sql, sql.len()), 24);
        assert_eq!(previous_word_start(sql, 24), 17);
        assert_eq!(previous_word_start(sql, 7), 0);
        assert_eq!(next_word_end(sql, 0), 6);
        assert_eq!(next_word_end(sql, 6), 11);
        assert_eq!(next_word_end(sql, sql.len()), sql.len());
        assert_eq!(word_at(sql, 8), 7..11);
        assert_eq!(word_at(sql, sql.len()), 24..29);
    }

    #[test]
    fn scrolling_keeps_the_caret_inside_the_field() {
        let (view, caret) = (px(100.0), px(size::OPTICAL));
        assert_eq!(scroll_to_show(px(0.0), px(40.0), px(80.0), view), px(0.0));
        assert_eq!(
            scroll_to_show(px(0.0), px(250.0), px(300.0), view),
            px(250.0) + caret - view
        );
        assert_eq!(scroll_to_show(px(150.0), px(20.0), px(300.0), view), px(20.0));
        assert_eq!(scroll_to_show(px(120.0), px(180.0), px(300.0), view), px(120.0));
    }

    #[gpui::test]
    fn undo_steps_back_a_typed_word_at_a_time_and_redo_restores_it(cx: &mut TestAppContext) {
        let (input, cx) = host(cx, false);
        cx.simulate_input("hello world");
        cx.simulate_keystrokes("ctrl-z");
        assert_eq!(text(&input, cx), "hello ");
        cx.simulate_keystrokes("ctrl-z ctrl-z");
        assert_eq!(text(&input, cx), "");
        cx.simulate_keystrokes("ctrl-shift-z ctrl-y ctrl-y");
        assert_eq!(text(&input, cx), "hello world");
    }

    #[gpui::test]
    fn setting_the_content_from_code_starts_a_fresh_history(cx: &mut TestAppContext) {
        let (input, cx) = host(cx, false);
        cx.simulate_input("draft");
        input.update(cx, |input, cx| input.set_content("loaded", cx));
        cx.simulate_keystrokes("ctrl-z");
        assert_eq!(text(&input, cx), "loaded");
    }

    #[gpui::test]
    fn ctrl_arrows_and_ctrl_backspace_work_by_word(cx: &mut TestAppContext) {
        let (input, cx) = host(cx, false);
        cx.simulate_input("select name from users");
        cx.simulate_keystrokes(&by_word("backspace"));
        assert_eq!(text(&input, cx), "select name from ");
        cx.simulate_keystrokes(&by_word("left left shift-right"));
        let selected = input.read_with(cx, |input, _| input.content[input.selected_range.clone()].to_owned());
        assert_eq!(selected, "name");
        cx.simulate_keystrokes(&by_word("delete"));
        assert_eq!(text(&input, cx), "select  from ");
    }

    #[gpui::test]
    fn a_masked_field_keeps_no_history_and_hides_its_word_breaks(cx: &mut TestAppContext) {
        let (input, cx) = host(cx, true);
        cx.simulate_input("correct horse");
        cx.simulate_keystrokes("ctrl-z");
        assert_eq!(text(&input, cx), "correct horse");
        input.read_with(cx, |input, _| assert!(input.undo.is_empty()));
        cx.simulate_keystrokes(&by_word("left"));
        input.read_with(cx, |input, _| assert_eq!(input.selected_range, 0..0));
    }

    #[gpui::test]
    fn text_input_accessibility_names_fields_and_redacts_masked_values(cx: &mut TestAppContext) {
        use gpui_kit::test::{TestQueryExt, TestWindowExt};

        let ((search, password), cx) = two_inputs(cx);
        search.update(cx, |input, cx| input.set_content("customer query", cx));
        password.update(cx, |input, cx| input.set_content("sensitive value", cx));
        cx.update(|window, cx| window.render_frame(cx));

        let (search_node, password_node) =
            cx.update(|window, _| (window.find_by_label("Search value"), window.find_by_label("Password")));
        assert_eq!(search_node.role(), Some(Role::TextInput));
        assert_eq!(search_node.label(), Some("Search value"));
        assert_eq!(search_node.placeholder(), Some("Search value"));
        assert_eq!(search_node.value(), Some("customer query"));

        assert_eq!(password_node.role(), Some(Role::PasswordInput));
        assert_eq!(password_node.label(), Some("Password"));
        assert_eq!(
            password_node.value(),
            None,
            "masked contents must stay out of accessibility output"
        );
    }

    #[gpui::test]
    fn text_input_can_name_an_empty_placeholder(cx: &mut TestAppContext) {
        use gpui_kit::test::{TestQueryExt, TestWindowExt};

        cx.update(bind_keys);
        let (host, cx) = cx
            .add_window_view(|_, cx| Host(cx.new(|cx| TextInput::new("", cx).accessibility_label("Edit cell value"))));
        cx.update(|window, cx| window.render_frame(cx));

        let input = host.read_with(cx, |host, _| host.0.clone());
        let node = cx.update(|window, _| window.find_by_label("Edit cell value"));
        assert_eq!(node.role(), Some(Role::TextInput));
        assert_eq!(node.label(), Some("Edit cell value"));
        assert_eq!(node.placeholder(), None);
        assert_eq!(node.value(), Some(""));
        input.read_with(cx, |input, _| assert_eq!(input.content(), ""));

        input.update(cx, |input, cx| {
            input.set_placeholder("Table name", cx);
            input.set_accessibility_label("Create table", cx);
        });
        cx.update(|window, cx| window.render_frame(cx));
        let node = cx.update(|window, _| window.find_by_label("Create table"));
        assert_eq!(node.label(), Some("Create table"));
        assert_eq!(node.placeholder(), Some("Table name"));
    }

    #[gpui::test]
    fn the_caret_stays_visible_when_the_text_is_wider_than_the_field(cx: &mut TestAppContext) {
        let (input, cx) = host(cx, false);
        cx.simulate_input("a fairly long connection string that cannot fit in a narrow field");
        cx.run_until_parked();
        input.read_with(cx, |input, _| {
            let (bounds, line) = (
                input.last_bounds.expect("drawn"),
                input.last_layout.as_ref().expect("laid out"),
            );
            assert!(line.width > bounds.size.width, "the text overflows the field");
            assert!(input.scroll_x > px(0.0));
            let caret = bounds.left() + input.text_origin(bounds, line.width) + line.x_for_index(input.cursor_offset());
            assert!(
                caret >= bounds.left() && caret <= bounds.right(),
                "caret {caret:?} outside {bounds:?}"
            );
        });
        cx.simulate_keystrokes("home");
        cx.run_until_parked();
        input.read_with(cx, |input, _| assert_eq!(input.scroll_x, px(0.0)));
    }

    #[gpui::test]
    fn double_click_selects_a_word_and_triple_click_selects_everything(cx: &mut TestAppContext) {
        let (input, cx) = host(cx, false);
        cx.simulate_input("select name");
        cx.run_until_parked();
        let position = input.read_with(cx, |input, _| {
            let (bounds, line) = (
                input.last_bounds.expect("drawn"),
                input.last_layout.as_ref().expect("laid out"),
            );
            gpui::point(bounds.left() + line.x_for_index(9), bounds.center().y)
        });
        let click = |click_count| MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::none(),
            click_count,
            first_mouse: false,
        };
        cx.simulate_event(click(2));
        input.read_with(cx, |input, _| assert_eq!(input.selected_range, 7..11));
        cx.simulate_event(click(3));
        input.read_with(cx, |input, _| assert_eq!(input.selected_range, 0..11));
    }

    #[gpui::test]
    fn an_edit_that_changes_nothing_keeps_the_redo_step(cx: &mut TestAppContext) {
        let (input, cx) = host(cx, false);
        cx.simulate_input("abc");
        cx.simulate_keystrokes(&format!("ctrl-z backspace delete {} ctrl-y", by_word("backspace")));
        assert_eq!(text(&input, cx), "abc");
    }

    #[gpui::test]
    fn the_platform_can_ask_for_a_point_in_an_empty_or_scrolled_field(cx: &mut TestAppContext) {
        let (input, cx) = host(cx, false);
        cx.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.set_placeholder("Host", cx);
                assert_eq!(
                    input.character_index_for_point(gpui::point(px(5.0), px(5.0)), window, cx),
                    Some(0)
                );
            })
        });
        cx.simulate_input("select name");
        cx.run_until_parked();
        cx.update(|window, cx| {
            input.update(cx, |input, cx| {
                let (bounds, line) = (
                    input.last_bounds.expect("drawn"),
                    input.last_layout.clone().expect("laid out"),
                );
                let at = gpui::point(bounds.left() + line.x_for_index(7) + px(1.0), bounds.center().y);
                assert_eq!(input.character_index_for_point(at, window, cx), Some(7));
            })
        });
    }
}
