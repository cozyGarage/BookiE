use bookie_core::CatalogObjectKind;
use gpui::{Context, Div, Stateful, div, prelude::*, px, rgb};

use crate::GridView;
use crate::assets::icon;
use crate::sidebar_state::ObjectState;
use crate::surfaces::{ListState, list_state, truncated};
use bookie_gpui::theme::{Theme, size};
use tokio_util::sync::CancellationToken;

pub(crate) fn kind_label(kind: CatalogObjectKind) -> &'static str {
    match kind {
        CatalogObjectKind::Routine => "Functions and procedures",
        CatalogObjectKind::Trigger => "Triggers",
        CatalogObjectKind::Sequence => "Sequences",
        CatalogObjectKind::Extension => "Extensions",
        CatalogObjectKind::Role => "Roles",
        CatalogObjectKind::Type => "Types",
        CatalogObjectKind::Grant => "Privileges",
    }
}

impl GridView {
    pub(crate) fn toggle_catalog_kind(&mut self, kind: CatalogObjectKind, cx: &mut Context<Self>) {
        if let Some(index) = self.sidebar.catalog.iter().position(|(open, _)| *open == kind) {
            self.sidebar.catalog.remove(index);
            return;
        }
        let Some(session) = self.live.clone() else {
            return;
        };
        let request = std::sync::Arc::new(());
        self.sidebar.catalog.push((kind, ObjectState::Loading(request.clone())));
        let started_by = session.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { session.catalog_objects(kind) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !this.is_current_session(&started_by) {
                    return;
                }
                if this.sidebar.finish_catalog_load(kind, &request, result) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn show_object_definition(&mut self, object: bookie_core::CatalogObject, cx: &mut Context<Self>) {
        let Some(session) = self.live.clone() else {
            return;
        };
        if self.privacy_mode {
            self.status = "Definitions are hidden in privacy mode".into();
            cx.notify();
            return;
        }
        let started_by = session.clone();
        let name = object.name.clone();
        let request = self.begin_info_request();
        self.status = format!("Reading the definition of {name}…");
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_executor()
                .spawn(async move { session.object_definition(&object, &CancellationToken::new()) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !this.is_current_session(&started_by) || this.privacy_mode || this.structure.info_request != request
                {
                    return;
                }
                match read {
                    Ok(text) => {
                        this.show_info(request, text, true);
                        this.status = format!("Definition of {name}");
                    }
                    Err(message) => this.report_failure("read the definition", &message),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn catalog_lines(&self) -> Vec<CatalogLine> {
        let Some(session) = self.live.as_ref() else {
            return Vec::new();
        };
        let kinds = session.catalog_kinds();
        if kinds.is_empty() {
            return Vec::new();
        }
        let mut lines = vec![CatalogLine::Header(kinds.len())];
        if !self.sidebar.catalog_open {
            return lines;
        }
        for (index, kind) in kinds.iter().copied().enumerate() {
            lines.push(CatalogLine::Kind(index, kind));
            let entries = match self.catalog_state(kind) {
                Some(ObjectState::Loaded(objects)) if !objects.is_empty() => objects.len(),
                Some(_) => 1,
                None => 0,
            };
            lines.extend((0..entries).map(|entry| CatalogLine::Entry(kind, entry)));
        }
        lines
    }

    fn catalog_state(&self, kind: CatalogObjectKind) -> Option<&ObjectState> {
        self.sidebar
            .catalog
            .iter()
            .find(|(open, _)| *open == kind)
            .map(|(_, state)| state)
    }

    pub(crate) fn catalog_line(&self, line: &CatalogLine, theme: Theme, cx: &mut Context<Self>) -> gpui::AnyElement {
        match *line {
            CatalogLine::Header(count) => tree_line(
                theme,
                "catalog".into(),
                0.0,
                "Catalog".into(),
                count.to_string(),
                Some(self.sidebar.catalog_open),
            )
            .font_weight(gpui::FontWeight::MEDIUM)
            .on_click(cx.listener(|this, _, _, cx| {
                this.sidebar.catalog_open = !this.sidebar.catalog_open;
                cx.notify();
            }))
            .into_any_element(),
            CatalogLine::Kind(index, kind) => {
                let state = self.catalog_state(kind);
                let count = match state {
                    Some(ObjectState::Loaded(objects)) => objects.len().to_string(),
                    _ => String::new(),
                };
                tree_line(
                    theme,
                    ("catalog-kind", index).into(),
                    1.0,
                    kind_label(kind).into(),
                    count,
                    Some(state.is_some()),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_catalog_kind(kind, cx);
                    cx.notify();
                }))
                .into_any_element()
            }
            CatalogLine::Entry(kind, entry) => {
                let row = state_row(self.catalog_state(kind), kind, entry, theme, self.privacy_mode);
                if matches!(kind, CatalogObjectKind::Routine | CatalogObjectKind::Trigger)
                    && let Some(ObjectState::Loaded(objects)) = self.catalog_state(kind)
                    && let Some(object) = objects.get(entry).cloned()
                {
                    return div()
                        .debug_selector(move || format!("catalog-{}-{entry}", kind.as_str()))
                        .cursor_pointer()
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                                this.show_object_definition(object.clone(), cx);
                            }),
                        )
                        .child(row)
                        .into_any_element();
                }
                let sequence = match self.catalog_state(kind) {
                    Some(ObjectState::Loaded(objects)) if kind == CatalogObjectKind::Sequence => {
                        objects.get(entry).cloned()
                    }
                    _ => None,
                };
                match sequence {
                    Some(object) => div()
                        .on_mouse_down(
                            gpui::MouseButton::Right,
                            cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                                this.open_sequence_menu(&object, window, cx);
                            }),
                        )
                        .child(row)
                        .into_any_element(),
                    None => row,
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CatalogLine {
    Header(usize),
    Kind(usize, CatalogObjectKind),
    Entry(CatalogObjectKind, usize),
}

fn state_row(
    state: Option<&ObjectState>,
    kind: CatalogObjectKind,
    entry: usize,
    theme: Theme,
    privacy: bool,
) -> gpui::AnyElement {
    match state {
        Some(ObjectState::Loading(_)) | None => catalog_note(ListState::Loading("Loading…"), theme),
        Some(ObjectState::Failed(message)) => catalog_note(ListState::Failed(catalog_error(message, privacy)), theme),
        Some(ObjectState::Loaded(objects)) => match objects.get(entry) {
            Some(object) => object_row(object, format!("catalog-object-{kind:?}-{entry}"), theme),
            None => catalog_note(ListState::Empty("Nothing of this kind was found"), theme),
        },
    }
}

fn catalog_error(message: &str, privacy: bool) -> &str {
    if privacy && !message.is_empty() {
        "Could not load catalog"
    } else {
        message
    }
}

fn tree_line(
    theme: Theme,
    id: gpui::ElementId,
    depth: f32,
    label: String,
    detail: String,
    chevron: Option<bool>,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .h(px(size::TREE_ROW))
        .pl(px(crate::chrome::tree_indent(depth)))
        .pr(px(size::SM))
        .gap_1()
        .rounded(px(theme.radius))
        .cursor_pointer()
        .hover(move |style| style.bg(rgb(theme.accent)))
        .child(div().w(px(size::CHEVRON)).flex_none().children(chevron.map(|open| {
            icon(
                if open { "chevron-down" } else { "chevron-right" },
                theme.muted_foreground,
            )
        })))
        .child(truncated("label", label).flex_1())
        .child(
            div()
                .text_size(px(size::TEXT_SMALL))
                .text_color(rgb(theme.muted_foreground))
                .child(detail),
        )
}

fn object_row(object: &bookie_core::CatalogObject, id: String, theme: Theme) -> gpui::AnyElement {
    let name = match &object.schema {
        Some(schema) => format!("{schema}.{}", object.name),
        None => object.name.clone(),
    };
    div()
        .flex()
        .items_center()
        .h(px(size::TREE_ROW))
        .pl(px(crate::chrome::tree_indent(2.0) + size::CHEVRON))
        .pr(px(size::SM))
        .text_size(px(size::TEXT_SMALL))
        .child(truncated(id, name).flex_1())
        .child(
            div()
                .text_color(rgb(theme.muted_foreground))
                .child(object.detail.clone().unwrap_or_default()),
        )
        .into_any_element()
}

fn catalog_note(state: ListState<'_>, theme: Theme) -> gpui::AnyElement {
    list_state(state, theme)
        .h(px(size::TREE_ROW))
        .py_0()
        .pr(px(size::SM))
        .pl(px(crate::chrome::tree_indent(2.0) + size::CHEVRON))
        .text_size(px(size::TEXT_SMALL))
        .into_any_element()
}

#[cfg(test)]
mod privacy_tests {
    #[test]
    fn catalog_failure_hides_connection_details_only_in_privacy_mode() {
        let error = "fixture-user@private-db.example:56789 catalog failure";
        assert_eq!(super::catalog_error(error, false), error);
        assert_eq!(super::catalog_error(error, true), "Could not load catalog");
        assert_eq!(super::catalog_error("", true), "");
    }
}
