use gpui::Entity;

use crate::text_input::TextInput;

pub(crate) struct FieldRow {
    pub name: String,
    pub data_type: String,
    pub primary_key: bool,
}

pub(crate) enum FieldState {
    Loading(std::sync::Arc<()>),
    Loaded(Vec<FieldRow>),
    Failed(String),
}

pub(crate) enum ObjectState {
    Loading(std::sync::Arc<()>),
    Loaded(Vec<bookie_core::CatalogObject>),
    Failed(String),
}

pub(crate) struct SidebarState {
    pub catalog_open: bool,
    pub catalog: Vec<(bookie_core::CatalogObjectKind, ObjectState)>,
    pub fields: Vec<(bookie_core::TableInfo, FieldState)>,
    pub open: bool,
    pub window_width: f32,
    pub width: f32,
    pub resizing: bool,
    pub regex: bool,
    pub active_only: bool,
    pub search: Entity<TextInput>,
    pub connection_open: bool,
    pub database_open: bool,
    pub collapsed_schemas: bookie_results::sidebar_tree::CollapseState,
    pub hidden_schemas: std::collections::HashSet<String>,
    pub hidden_schemas_edited: bool,
    pub narrow_handled: bool,
    pub failed_connect: Option<(bookie_gpui::live::Origin, String)>,
    pub scroll: gpui::UniformListScrollHandle,
    pub reveal: std::cell::RefCell<Option<bookie_core::TableInfo>>,
}

impl SidebarState {
    pub const DEFAULT_WIDTH: f32 = 340.0;
    pub const NARROW_WINDOW: f32 = 760.0;

    pub fn finish_field_load(
        &mut self,
        table: &bookie_core::TableInfo,
        request: &std::sync::Arc<()>,
        result: Result<Vec<FieldRow>, String>,
    ) -> bool {
        let Some((_, state)) = self.fields.iter_mut().find(|(open, _)| open == table) else {
            return false;
        };
        if !matches!(state, FieldState::Loading(current) if std::sync::Arc::ptr_eq(current, request)) {
            return false;
        }
        *state = match result {
            Ok(fields) => FieldState::Loaded(fields),
            Err(error) => FieldState::Failed(error),
        };
        true
    }

    pub fn finish_catalog_load(
        &mut self,
        kind: bookie_core::CatalogObjectKind,
        request: &std::sync::Arc<()>,
        result: Result<Vec<bookie_core::CatalogObject>, String>,
    ) -> bool {
        let Some((_, state)) = self.catalog.iter_mut().find(|(open, _)| *open == kind) else {
            return false;
        };
        if !matches!(state, ObjectState::Loading(current) if std::sync::Arc::ptr_eq(current, request)) {
            return false;
        }
        *state = match result {
            Ok(objects) => ObjectState::Loaded(objects),
            Err(error) => ObjectState::Failed(error),
        };
        true
    }

    pub fn collapse_when_narrow(&mut self, window_width: f32) {
        self.window_width = window_width;
        let (handled, collapse) = narrow_step(window_width, self.narrow_handled);
        self.narrow_handled = handled;
        if collapse {
            self.open = false;
        }
    }

    pub fn new(search: Entity<TextInput>) -> Self {
        Self {
            catalog_open: true,
            catalog: Vec::new(),
            fields: Vec::new(),
            open: true,
            window_width: f32::MAX,
            width: Self::DEFAULT_WIDTH,
            resizing: false,
            regex: false,
            active_only: false,
            search,
            connection_open: true,
            database_open: true,
            collapsed_schemas: Default::default(),
            hidden_schemas: Default::default(),
            hidden_schemas_edited: false,
            narrow_handled: false,
            failed_connect: None,
            scroll: gpui::UniformListScrollHandle::new(),
            reveal: std::cell::RefCell::new(None),
        }
    }
}

fn narrow_step(window_width: f32, handled: bool) -> (bool, bool) {
    if window_width >= SidebarState::NARROW_WINDOW {
        (false, false)
    } else {
        (true, !handled)
    }
}

#[cfg(test)]
mod narrow_tests {
    use super::narrow_step;

    #[test]
    fn a_narrow_window_collapses_once_and_a_wide_one_rearms() {
        assert_eq!(narrow_step(700.0, false), (true, true));
        assert_eq!(narrow_step(700.0, true), (true, false));
        assert_eq!(narrow_step(760.0, false), (false, false));
        assert_eq!(narrow_step(1100.0, true), (false, false));
        assert_eq!(narrow_step(700.0, false), (true, true));
    }
}
