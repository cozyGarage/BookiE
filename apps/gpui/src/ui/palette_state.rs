use gpui::Entity;

use crate::text_input::TextInput;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaletteMode {
    Commands,
    Tables,
    Columns,
    ToggleColumn,
    ChartValues,
    Shortcuts,
    Snippets,
    NameSnippet,
    DeleteSnippet,
    SequenceValue,
    ProcessId,
    Favorites,
    DeleteFavorite,
    SavedFilters,
    DeleteSavedFilter,
    NameFilter,
    SchemaContext,
    Themes,
    CompareTarget,
    ForeignKeyValue,
}

impl PaletteMode {
    pub fn placeholder(self) -> &'static str {
        match self {
            PaletteMode::Commands => "Type a command",
            PaletteMode::Tables => "Go to a table or favorite",
            PaletteMode::Columns => "Jump to a column",
            PaletteMode::ToggleColumn => "Choose a column to show or hide",
            PaletteMode::ChartValues => "Choose up to 5 numeric chart columns",
            PaletteMode::Shortcuts => "Search keyboard shortcuts",
            PaletteMode::Snippets => "Insert a saved snippet",
            PaletteMode::NameSnippet => "Type a name for this snippet, then press Enter",
            PaletteMode::DeleteSnippet => "Delete a saved snippet",
            PaletteMode::SequenceValue => "Type the next value for the sequence, then press Enter",
            PaletteMode::ProcessId => "Type the process id of the server query to cancel",
            PaletteMode::Favorites => "Open a favorite",
            PaletteMode::DeleteFavorite => "Delete a favorite",
            PaletteMode::SavedFilters => "Apply a saved filter",
            PaletteMode::DeleteSavedFilter => "Delete a saved filter",
            PaletteMode::NameFilter => "Type a name for this filter, then press Enter",
            PaletteMode::SchemaContext => "Type a target schema or database",
            PaletteMode::Themes => "Choose a color theme",
            PaletteMode::CompareTarget => "Choose the table to compare with",
            PaletteMode::ForeignKeyValue => "Search the referenced values",
        }
    }
}

pub(crate) struct PaletteState {
    pub input: Entity<TextInput>,
    pub open: bool,
    pub index: usize,
    pub scroll: gpui::UniformListScrollHandle,
    pub fonts: bool,
    pub mode: PaletteMode,
    pub address: Option<String>,
    pub pattern: Option<String>,
    pub follow: Option<String>,
    pub delimiter: Option<bookie_gpui::csv_delimiter::Parsed>,
    pub limit: Option<bookie_gpui::export_limit::Parsed>,
    pub recent: Vec<&'static str>,
}

impl PaletteState {
    pub fn new(input: Entity<TextInput>) -> Self {
        Self {
            input,
            open: false,
            index: 0,
            scroll: gpui::UniformListScrollHandle::new(),
            fonts: false,
            mode: PaletteMode::Commands,
            address: None,
            pattern: None,
            follow: None,
            delimiter: None,
            limit: None,
            recent: Vec::new(),
        }
    }
}
