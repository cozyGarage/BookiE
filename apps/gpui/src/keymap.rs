use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Command {
    Palette,
    QuickSwitcher,
    JumpColumn,
    RevealInSidebar,
    Shortcuts,
    SaveFavorite,
    Favorites,
    SaveChanges,
    DeleteRows,
    InsertRow,
    Undo,
    Redo,
    Filter,
    CopyCells,
    CopyCellsWithHeaders,
    PasteCells,
    ToggleSidebar,
    TogglePrivacy,
    NewQuery,
    RunQuery,
    RunAtCursor,
    ToggleResults,
    ToggleDetail,
    CloseTab,
    ReopenTab,
    RecentTab,
    ToggleBookmark,
    NextBookmark,
    PreviousBookmark,
    GoToTab1,
    GoToTab2,
    GoToTab3,
    GoToTab4,
    GoToTab5,
    GoToTab6,
    GoToTab7,
    GoToTab8,
    GoToLastTab,
}

impl Command {
    pub const ALL: [Command; 38] = [
        Command::Palette,
        Command::QuickSwitcher,
        Command::JumpColumn,
        Command::RevealInSidebar,
        Command::Shortcuts,
        Command::SaveFavorite,
        Command::Favorites,
        Command::SaveChanges,
        Command::DeleteRows,
        Command::InsertRow,
        Command::Undo,
        Command::Redo,
        Command::Filter,
        Command::CopyCells,
        Command::CopyCellsWithHeaders,
        Command::PasteCells,
        Command::ToggleSidebar,
        Command::TogglePrivacy,
        Command::NewQuery,
        Command::RunQuery,
        Command::RunAtCursor,
        Command::ToggleResults,
        Command::ToggleDetail,
        Command::CloseTab,
        Command::ReopenTab,
        Command::RecentTab,
        Command::ToggleBookmark,
        Command::NextBookmark,
        Command::PreviousBookmark,
        Command::GoToTab1,
        Command::GoToTab2,
        Command::GoToTab3,
        Command::GoToTab4,
        Command::GoToTab5,
        Command::GoToTab6,
        Command::GoToTab7,
        Command::GoToTab8,
        Command::GoToLastTab,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Command::Palette => "palette",
            Command::QuickSwitcher => "quick-switcher",
            Command::JumpColumn => "jump-column",
            Command::RevealInSidebar => "reveal-in-sidebar",
            Command::Shortcuts => "shortcuts",
            Command::SaveFavorite => "save-favorite",
            Command::Favorites => "favorites",
            Command::SaveChanges => "save-changes",
            Command::DeleteRows => "delete-rows",
            Command::InsertRow => "insert-row",
            Command::Undo => "undo",
            Command::Redo => "redo",
            Command::Filter => "filter",
            Command::CopyCells => "copy",
            Command::CopyCellsWithHeaders => "copy-with-headers",
            Command::PasteCells => "paste-cells",
            Command::ToggleSidebar => "toggle-sidebar",
            Command::TogglePrivacy => "toggle-privacy",
            Command::NewQuery => "new-query",
            Command::RunQuery => "run-query",
            Command::RunAtCursor => "run-at-cursor",
            Command::ToggleResults => "toggle-results",
            Command::ToggleDetail => "toggle-detail",
            Command::CloseTab => "close-tab",
            Command::ReopenTab => "reopen-tab",
            Command::RecentTab => "recent-tab",
            Command::ToggleBookmark => "toggle-bookmark",
            Command::NextBookmark => "next-bookmark",
            Command::PreviousBookmark => "previous-bookmark",
            Command::GoToTab1 => "go-to-tab-1",
            Command::GoToTab2 => "go-to-tab-2",
            Command::GoToTab3 => "go-to-tab-3",
            Command::GoToTab4 => "go-to-tab-4",
            Command::GoToTab5 => "go-to-tab-5",
            Command::GoToTab6 => "go-to-tab-6",
            Command::GoToTab7 => "go-to-tab-7",
            Command::GoToTab8 => "go-to-tab-8",
            Command::GoToLastTab => "go-to-last-tab",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Command::Palette => "Command palette",
            Command::QuickSwitcher => "Go to table…",
            Command::JumpColumn => "Jump to column…",
            Command::RevealInSidebar => "Reveal table in sidebar",
            Command::Shortcuts => "Keyboard shortcuts…",
            Command::SaveFavorite => "Save as favorite",
            Command::Favorites => "Open favorite…",
            Command::SaveChanges => "Save changes…",
            Command::DeleteRows => "Delete rows…",
            Command::InsertRow => "Add row…",
            Command::Undo => "Undo edit",
            Command::Redo => "Redo edit",
            Command::Filter => "Filter rows",
            Command::CopyCells => "Copy selected rows as TSV",
            Command::CopyCellsWithHeaders => "Copy selected rows as TSV with headers",
            Command::PasteCells => "Paste cells at the active cell",
            Command::ToggleSidebar => "Show or hide sidebar",
            Command::TogglePrivacy => "Toggle privacy mode",
            Command::NewQuery => "New query",
            Command::RunQuery => "Run all",
            Command::RunAtCursor => "Run statement",
            Command::ToggleResults => "Show or hide results panel",
            Command::ToggleDetail => "Show or hide detail panel",
            Command::CloseTab => "Close the current tab",
            Command::ReopenTab => "Reopen the last closed tab",
            Command::RecentTab => "Switch to the previous tab",
            Command::ToggleBookmark => "Toggle bookmark on the current line",
            Command::NextBookmark => "Go to next bookmark",
            Command::PreviousBookmark => "Go to previous bookmark",
            Command::GoToTab1 => "Go to tab 1",
            Command::GoToTab2 => "Go to tab 2",
            Command::GoToTab3 => "Go to tab 3",
            Command::GoToTab4 => "Go to tab 4",
            Command::GoToTab5 => "Go to tab 5",
            Command::GoToTab6 => "Go to tab 6",
            Command::GoToTab7 => "Go to tab 7",
            Command::GoToTab8 => "Go to tab 8",
            Command::GoToLastTab => "Go to the last tab",
        }
    }

    pub fn tab_position(self) -> Option<Option<usize>> {
        match self {
            Command::GoToTab1 => Some(Some(0)),
            Command::GoToTab2 => Some(Some(1)),
            Command::GoToTab3 => Some(Some(2)),
            Command::GoToTab4 => Some(Some(3)),
            Command::GoToTab5 => Some(Some(4)),
            Command::GoToTab6 => Some(Some(5)),
            Command::GoToTab7 => Some(Some(6)),
            Command::GoToTab8 => Some(Some(7)),
            Command::GoToLastTab => Some(None),
            _ => None,
        }
    }

    pub fn for_action(id: &str) -> Option<Command> {
        let name = match id {
            "query" => "new-query",
            "run" => "run-query",
            "results" => "toggle-results",
            "sidebar" => "toggle-sidebar",
            "detail" => "toggle-detail",
            "undo-edit" => "undo",
            "redo-edit" => "redo",
            "reveal-sidebar" => "reveal-in-sidebar",
            other => other,
        };
        Command::parse(name)
    }

    fn parse(name: &str) -> Option<Command> {
        Command::ALL.into_iter().find(|command| command.name() == name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Chord {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: String,
}

impl Chord {
    pub fn new(ctrl: bool, shift: bool, alt: bool, key: &str) -> Chord {
        Chord {
            ctrl,
            shift,
            alt,
            key: key.to_ascii_lowercase(),
        }
    }

    pub fn function_key(&self) -> bool {
        self.key.len() >= 2 && self.key.starts_with('f') && self.key[1..].chars().all(|digit| digit.is_ascii_digit())
    }

    pub fn allows_while_typing(&self) -> bool {
        self.ctrl || self.alt || self.function_key()
    }

    pub fn parse(text: &str) -> Result<Chord, String> {
        let mut chord = Chord::new(false, false, false, "");
        let parts: Vec<&str> = text.split('-').collect();
        let (key, modifiers) = parts.split_last().ok_or("empty shortcut")?;
        for modifier in modifiers {
            match modifier.to_ascii_lowercase().as_str() {
                "ctrl" => chord.ctrl = true,
                "shift" => chord.shift = true,
                "alt" => chord.alt = true,
                other => return Err(format!("unknown modifier {other}")),
            }
        }
        if key.is_empty() {
            return Err("a shortcut needs a key".into());
        }
        chord.key = key.to_ascii_lowercase();
        if !chord.allows_while_typing() {
            return Err("a shortcut needs ctrl, alt or a function key so typing is not captured".into());
        }
        Ok(chord)
    }

    pub fn spec(&self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("ctrl".to_string());
        }
        if self.shift {
            parts.push("shift".to_string());
        }
        if self.alt {
            parts.push("alt".to_string());
        }
        parts.push(self.key.clone());
        parts.join("-")
    }

    pub fn label(&self) -> String {
        let modifiers = [(self.ctrl, "Ctrl"), (self.shift, "Shift"), (self.alt, "Alt")];
        let mut parts: Vec<String> = modifiers
            .into_iter()
            .filter(|(held, _)| *held)
            .map(|(_, name)| name.to_string())
            .collect();
        parts.push(key_label(&self.key));
        parts.join("+")
    }
}

fn key_label(key: &str) -> String {
    match key {
        "pageup" => "Page Up".into(),
        "pagedown" => "Page Down".into(),
        _ => {
            let mut letters = key.chars();
            letters
                .next()
                .map(|first| first.to_uppercase().chain(letters).collect())
                .unwrap_or_default()
        }
    }
}

pub fn with_shortcut(label: &str, chord: Option<&Chord>) -> String {
    chord.map_or_else(|| label.to_string(), |chord| format!("{label} · {}", chord.label()))
}

pub fn last_edit_chord() -> Chord {
    Chord::new(true, false, true, "-")
}

pub fn full_value_chord() -> Chord {
    Chord::new(false, false, true, "enter")
}

pub fn completion_chord() -> Chord {
    Chord::new(true, false, false, "space")
}

const UNBOUND: &str = "none";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RebindError {
    Taken(Command),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    bindings: BTreeMap<Command, Chord>,
}

impl Default for Keymap {
    fn default() -> Self {
        let chord = |ctrl, shift, key| Chord::new(ctrl, shift, false, key);
        Keymap {
            bindings: BTreeMap::from([
                (Command::Palette, chord(true, true, "p")),
                (Command::QuickSwitcher, chord(true, false, "p")),
                (Command::JumpColumn, chord(true, true, "j")),
                (Command::RevealInSidebar, chord(true, true, "l")),
                (Command::Shortcuts, chord(false, false, "f1")),
                (Command::SaveFavorite, chord(true, false, "d")),
                (Command::Favorites, chord(true, true, "b")),
                (Command::SaveChanges, chord(true, false, "s")),
                (Command::DeleteRows, chord(true, false, "delete")),
                (Command::InsertRow, chord(true, false, "n")),
                (Command::Undo, chord(true, false, "z")),
                (Command::Redo, chord(true, false, "y")),
                (Command::Filter, chord(true, false, "f")),
                (Command::CopyCells, chord(true, false, "c")),
                (Command::CopyCellsWithHeaders, chord(true, true, "c")),
                (Command::PasteCells, chord(true, false, "v")),
                (Command::ToggleSidebar, chord(true, false, "b")),
                (Command::TogglePrivacy, chord(true, true, "f12")),
                (Command::NewQuery, chord(true, false, "t")),
                (Command::RunAtCursor, chord(true, false, "enter")),
                (Command::RunQuery, chord(true, true, "enter")),
                (Command::ToggleResults, chord(true, false, "j")),
                (Command::ToggleDetail, chord(false, false, "f3")),
                (Command::CloseTab, chord(true, false, "w")),
                (Command::ReopenTab, chord(true, true, "t")),
                (Command::RecentTab, chord(true, false, "tab")),
                (Command::ToggleBookmark, chord(true, false, "f2")),
                (Command::NextBookmark, chord(true, true, "down")),
                (Command::PreviousBookmark, chord(true, true, "up")),
                (Command::GoToTab1, chord(true, false, "1")),
                (Command::GoToTab2, chord(true, false, "2")),
                (Command::GoToTab3, chord(true, false, "3")),
                (Command::GoToTab4, chord(true, false, "4")),
                (Command::GoToTab5, chord(true, false, "5")),
                (Command::GoToTab6, chord(true, false, "6")),
                (Command::GoToTab7, chord(true, false, "7")),
                (Command::GoToTab8, chord(true, false, "8")),
                (Command::GoToLastTab, chord(true, false, "9")),
            ]),
        }
    }
}

impl Keymap {
    pub fn resolve(&self, chord: &Chord) -> Option<Command> {
        self.bindings
            .iter()
            .find(|(_, bound)| *bound == chord)
            .map(|(command, _)| *command)
    }

    pub fn binding(&self, command: Command) -> Option<&Chord> {
        self.bindings.get(&command)
    }

    pub fn rebind(&mut self, command: Command, chord: Chord) -> Result<(), RebindError> {
        if let Some(owner) = self.resolve(&chord).filter(|owner| *owner != command) {
            return Err(RebindError::Taken(owner));
        }
        self.bindings.insert(command, chord);
        Ok(())
    }

    pub fn owners_of(&self, chord: &Chord, except: Command) -> Vec<Command> {
        self.bindings
            .iter()
            .filter(|(owner, bound)| *bound == chord && **owner != except)
            .map(|(owner, _)| *owner)
            .collect()
    }

    pub fn unbind(&mut self, command: Command) {
        self.bindings.remove(&command);
    }

    pub fn reset(&mut self, command: Command) {
        match Keymap::default().bindings.remove(&command) {
            Some(chord) => {
                self.rebind_taking(command, chord);
            }
            None => self.unbind(command),
        }
    }

    pub fn rebind_taking(&mut self, command: Command, chord: Chord) -> Vec<Command> {
        let displaced: Vec<Command> = self
            .bindings
            .iter()
            .filter(|(owner, bound)| **bound == chord && **owner != command)
            .map(|(owner, _)| *owner)
            .collect();
        for owner in &displaced {
            self.bindings.remove(owner);
        }
        self.bindings.insert(command, chord);
        displaced
    }

    pub fn overrides_json(&self) -> String {
        let defaults = Keymap::default();
        let overrides: BTreeMap<&str, String> = Command::ALL
            .into_iter()
            .filter(|command| self.binding(*command) != defaults.binding(*command))
            .map(|command| {
                let text = self.binding(command).map_or_else(|| UNBOUND.to_string(), Chord::spec);
                (command.name(), text)
            })
            .collect();
        serde_json::to_string(&overrides).unwrap_or_else(|_| "{}".into())
    }

    pub fn from_overrides(json: &str) -> Result<Keymap, String> {
        Ok(Self::load_overrides(json)?.0)
    }

    pub fn load_overrides(json: &str) -> Result<(Keymap, Vec<String>), String> {
        let overrides: BTreeMap<String, String> = serde_json::from_str(json).map_err(|error| error.to_string())?;
        let mut keymap = Keymap::default();
        let mut wanted = Vec::new();
        let mut removed = Vec::new();
        let mut ignored = Vec::new();
        for (name, text) in overrides {
            let command = Command::parse(&name).ok_or_else(|| format!("unknown command {name}"))?;
            if text == UNBOUND {
                removed.push(command);
            } else {
                match Chord::parse(&text) {
                    Ok(chord) => wanted.push((command, chord)),
                    Err(reason) => ignored.push(format!("{}: {reason}", command.name())),
                }
            }
        }
        for command in wanted.iter().map(|(command, _)| command).chain(&removed) {
            keymap.bindings.remove(command);
        }
        for (command, chord) in wanted {
            keymap
                .rebind(command, chord.clone())
                .map_err(|RebindError::Taken(owner)| {
                    format!("{} is already used by {}", chord.label(), owner.name())
                })?;
        }
        Ok((keymap, ignored))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_digits_are_the_default_tab_shortcuts() {
        let keymap = Keymap::default();
        for (digit, command) in (1..=8).map(|n| n.to_string()).zip(&Command::ALL[29..37]) {
            assert_eq!(keymap.resolve(&Chord::new(true, false, false, &digit)), Some(*command));
            assert_eq!(command.name(), format!("go-to-tab-{digit}"));
        }
        assert_eq!(
            keymap.resolve(&Chord::new(true, false, false, "9")),
            Some(Command::GoToLastTab)
        );
        assert_eq!(Command::GoToTab3.tab_position(), Some(Some(2)));
        assert_eq!(Command::GoToLastTab.tab_position(), Some(None));
        assert_eq!(Command::CloseTab.tab_position(), None);
    }

    #[test]
    fn the_default_map_resolves_every_command_to_a_distinct_chord() {
        let keymap = Keymap::default();
        for command in Command::ALL {
            let chord = keymap.binding(command).expect("bound");
            assert_eq!(keymap.resolve(chord), Some(command));
        }
        assert_eq!(
            keymap.resolve(&Chord::parse("ctrl-shift-p").unwrap()),
            Some(Command::Palette)
        );
        assert_eq!(
            keymap.resolve(&Chord::parse("f3").unwrap()),
            Some(Command::ToggleDetail)
        );
        assert_eq!(
            keymap.resolve(&Chord::parse("ctrl-enter").unwrap()),
            Some(Command::RunAtCursor)
        );
        assert_eq!(
            keymap.resolve(&Chord::parse("ctrl-shift-enter").unwrap()),
            Some(Command::RunQuery)
        );
        assert_eq!(
            keymap.resolve(&Chord::parse("ctrl-j").unwrap()),
            Some(Command::ToggleResults)
        );
    }

    #[test]
    fn the_detail_panel_command_uses_the_toggle_detail_shortcut() {
        assert_eq!(Command::for_action("detail"), Some(Command::ToggleDetail));
        assert_eq!(Command::for_action("results"), Some(Command::ToggleResults));
        assert_eq!(full_value_chord().label(), "Alt+Enter");
        assert_eq!(completion_chord().label(), "Ctrl+Space");
    }

    #[test]
    fn closing_and_reopening_a_tab_use_the_same_chords_as_the_gtk_app() {
        let keymap = Keymap::default();
        assert_eq!(
            keymap.resolve(&Chord::parse("ctrl-w").unwrap()),
            Some(Command::CloseTab)
        );
        assert_eq!(
            keymap.resolve(&Chord::parse("ctrl-shift-t").unwrap()),
            Some(Command::ReopenTab)
        );
        assert_eq!(Command::CloseTab.title(), "Close the current tab");
        assert_eq!(Command::ReopenTab.title(), "Reopen the last closed tab");
    }

    #[test]
    fn bookmark_commands_use_the_same_chords_as_the_gtk_app() {
        let keymap = Keymap::default();
        for (spec, command) in [
            ("ctrl-f2", Command::ToggleBookmark),
            ("ctrl-shift-down", Command::NextBookmark),
            ("ctrl-shift-up", Command::PreviousBookmark),
        ] {
            assert_eq!(keymap.resolve(&Chord::parse(spec).unwrap()), Some(command));
            assert_eq!(Command::for_action(command.name()), Some(command));
        }
    }

    #[test]
    fn chords_parse_and_refuse_keys_that_would_capture_typing() {
        assert_eq!(Chord::parse("Ctrl-Alt-K").unwrap(), Chord::new(true, false, true, "k"));
        assert!(Chord::parse("k").is_err());
        assert!(Chord::parse("shift-k").is_err());
        assert!(Chord::parse("ctrl-").is_err());
        assert!(Chord::parse("hyper-k").is_err());
        assert_eq!(Chord::parse("ctrl-shift-p").unwrap().spec(), "ctrl-shift-p");
    }

    #[test]
    fn shortcut_text_reads_as_capitalised_keys_joined_by_plus() {
        assert_eq!(Chord::parse("ctrl-shift-p").unwrap().label(), "Ctrl+Shift+P");
        assert_eq!(Chord::parse("ctrl-enter").unwrap().label(), "Ctrl+Enter");
        assert_eq!(Chord::parse("f1").unwrap().label(), "F1");
        assert_eq!(Chord::parse("ctrl-pagedown").unwrap().label(), "Ctrl+Page Down");
        assert_eq!(last_edit_chord().label(), "Ctrl+Alt+-");
        assert_eq!(
            with_shortcut("Command palette", Some(&Chord::parse("ctrl-shift-p").unwrap())),
            "Command palette · Ctrl+Shift+P"
        );
        assert_eq!(with_shortcut("Run", None), "Run");
    }

    #[test]
    fn rebinding_moves_a_command_and_refuses_a_taken_chord() {
        let mut keymap = Keymap::default();
        keymap
            .rebind(Command::ToggleSidebar, Chord::parse("alt-b").unwrap())
            .unwrap();
        assert_eq!(keymap.resolve(&Chord::parse("ctrl-b").unwrap()), None);
        assert_eq!(
            keymap.resolve(&Chord::parse("alt-b").unwrap()),
            Some(Command::ToggleSidebar)
        );
        assert_eq!(
            keymap.rebind(Command::NewQuery, Chord::parse("ctrl-f").unwrap()),
            Err(RebindError::Taken(Command::Filter))
        );
        assert_eq!(
            keymap.binding(Command::NewQuery),
            Some(&Chord::parse("ctrl-t").unwrap())
        );
    }

    #[test]
    fn overrides_swap_bindings_and_bad_files_are_errors() {
        let swapped = Keymap::from_overrides(r#"{"filter":"ctrl-b","toggle-sidebar":"ctrl-f"}"#).unwrap();
        assert_eq!(swapped.resolve(&Chord::parse("ctrl-b").unwrap()), Some(Command::Filter));
        assert_eq!(
            swapped.resolve(&Chord::parse("ctrl-f").unwrap()),
            Some(Command::ToggleSidebar)
        );
        assert!(Keymap::from_overrides(r#"{"nope":"ctrl-b"}"#).is_err());
        assert!(Keymap::from_overrides(r#"{"filter":"ctrl-t"}"#).is_err());
        assert_eq!(
            Keymap::from_overrides(r#"{"filter":"x"}"#)
                .unwrap()
                .binding(Command::Filter),
            Keymap::default().binding(Command::Filter)
        );
        assert!(Keymap::from_overrides("not json").is_err());
        assert_eq!(Keymap::from_overrides("{}").unwrap(), Keymap::default());
    }

    #[test]
    fn a_shortcut_can_be_removed_reset_and_taken_from_its_holder() {
        let mut keymap = Keymap::default();
        keymap.unbind(Command::Filter);
        assert_eq!(keymap.binding(Command::Filter), None);
        keymap.reset(Command::Filter);
        assert_eq!(
            keymap.binding(Command::Filter),
            Keymap::default().binding(Command::Filter)
        );

        let ctrl_b = Chord::parse("ctrl-b").unwrap();
        assert_eq!(
            keymap.rebind_taking(Command::Filter, ctrl_b.clone()),
            vec![Command::ToggleSidebar]
        );
        assert_eq!(keymap.binding(Command::Filter), Some(&ctrl_b));
        assert_eq!(keymap.binding(Command::ToggleSidebar), None);
        assert_eq!(keymap.resolve(&ctrl_b), Some(Command::Filter));
        assert!(keymap.rebind_taking(Command::Filter, ctrl_b).is_empty());
    }

    #[test]
    fn overrides_hold_only_the_changes_and_load_back_to_the_same_map() {
        assert_eq!(Keymap::default().overrides_json(), "{}");
        let mut keymap = Keymap::default();
        keymap.rebind_taking(Command::Filter, Chord::parse("ctrl-b").unwrap());
        let json = keymap.overrides_json();
        assert!(json.contains("\"filter\":\"ctrl-b\""), "{json}");
        assert!(json.contains("\"toggle-sidebar\":\"none\""), "{json}");
        assert!(!json.contains("palette"), "{json}");
        assert_eq!(Keymap::from_overrides(&json).unwrap(), keymap);
    }

    #[test]
    fn a_bad_override_chord_is_ignored_without_dropping_valid_ones() {
        let (keymap, ignored) =
            Keymap::load_overrides(r#"{"filter":"g","toggle-sidebar":"alt-b","favorites":"shift-k"}"#).unwrap();
        assert_eq!(
            keymap.resolve(&Chord::parse("alt-b").unwrap()),
            Some(Command::ToggleSidebar)
        );
        assert_eq!(
            keymap.binding(Command::Filter),
            Keymap::default().binding(Command::Filter)
        );
        assert_eq!(
            keymap.binding(Command::Favorites),
            Keymap::default().binding(Command::Favorites)
        );
        assert_eq!(ignored.len(), 2, "{ignored:?}");
        assert!(ignored.iter().any(|entry| entry.contains("filter")), "{ignored:?}");
        assert!(ignored.iter().any(|entry| entry.contains("favorites")), "{ignored:?}");
    }
}
