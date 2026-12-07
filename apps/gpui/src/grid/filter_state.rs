use gpui::Entity;

use crate::text_input::TextInput;

pub(crate) struct FilterState {
    pub find: Entity<TextInput>,
    pub filter: Entity<TextInput>,
    pub filter_visible: bool,
    pub cursor: crate::MatchCursor,
    pub capped: bool,
    pub rule: crate::filter_rule_ui::FilterRuleState,
    pub server: crate::server_filter_ui::ServerFilterState,
    pub sort: crate::sort_dialog_ui::SortDialogState,
}

impl FilterState {
    pub(crate) fn new(find: Entity<TextInput>, filter: Entity<TextInput>) -> Self {
        Self {
            find,
            filter,
            filter_visible: false,
            cursor: crate::MatchCursor::default(),
            capped: false,
            rule: Default::default(),
            server: Default::default(),
            sort: Default::default(),
        }
    }
}
