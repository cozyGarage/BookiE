use crate::*;

impl GridView {
    pub(crate) fn run_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.dataset_count() == 0 || self.find_text(cx).is_empty() {
            return;
        }
        let cursor = &self.filters(cx).cursor;
        if !cursor.matches.is_empty() && cursor.status(false) != "No match" {
            self.step_match(forward, cx);
            return;
        }
        let (source, query) = (self.grid.source.clone(), self.find_text(cx));
        let pane = self.active_pane().clone();
        self.status = "Searching…".into();
        self.begin_background_with_context(
            Work::Scan,
            cx,
            move |cancel| source.find(&query, MAX_FIND_MATCHES, &cancel),
            move |this, found, cx| match found {
                Ok(found) => {
                    pane.update(cx, |pane, _| {
                        pane.filters.capped = found.capped;
                        pane.filters.cursor.set(found.matches);
                    });
                    if &pane == this.active_pane() {
                        this.step_match(forward, cx);
                    }
                }
                Err(message) => this.status = message.into(),
            },
        );
    }

    pub(crate) fn step_match(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Some(row) = self.update_filters(cx, |filters| filters.cursor.step(forward)) {
            if self.review_staged_row(Some(row), cx) {
                return;
            }
            let Some(at) = self.dataset_index_of(row) else {
                self.status = "Match is outside the filtered rows".into();
                return;
            };
            self.grid.selection = Some(Selection::after_click(None, at, false));
            if !self.continuous {
                self.grid.pager.contains_row(at);
            }
            let local = at.saturating_sub(self.base()) as usize;
            let projection = self.table(cx).read(cx).delegate().clone_projection();
            let column = self
                .grid
                .cell_cursor
                .map(|cursor| cursor.column)
                .filter(|column| projection.visible_index(*column).is_some())
                .or_else(|| projection.source_index(0))
                .unwrap_or(0);
            self.grid.cell_cursor = Some(Cursor { row: local, column });
        }
        let filters = self.filters(cx);
        self.status = filters.cursor.status(filters.capped);
    }

    pub(crate) fn find_text(&self, cx: &App) -> String {
        self.filters(cx).find.read(cx).content().to_string()
    }

    pub(crate) fn reset_find_cursor(pane: &Entity<crate::grid::grid_pane::GridPane>, cx: &mut App) {
        pane.update(cx, |pane, _| pane.filters.cursor = MatchCursor::default());
    }

    pub(crate) fn show_filter_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let filter = self.update_filters(cx, |filters| {
            filters.filter_visible = true;
            filters.filter.clone()
        });
        window.focus(&filter.read(cx).focus_handle(cx), cx);
    }

    pub(crate) fn apply_filter(&mut self, cx: &mut Context<Self>) {
        let content = self.filters(cx).filter.read(cx).content().to_string();
        if content.trim().is_empty() {
            return;
        }
        match parse_predicate(&content, self.grid.source.columns()) {
            Ok(predicate) => self.apply_predicate(predicate, cx),
            Err(message) => self.status = message,
        }
    }

    pub(crate) fn apply_predicate(&mut self, predicate: Predicate, cx: &mut Context<Self>) {
        if matches!(self.tabs.current(), Tab::Query) && self.run_tabs.slots.is_empty() {
            return;
        }
        if self.review_staged_row(None, cx) {
            return;
        }
        let source = self.grid.source.clone();
        self.status = "Filtering…".into();
        self.begin_background(
            Work::Scan,
            cx,
            move |cancel| source.filter(&predicate, &cancel),
            move |this, kept| {
                let kept = match kept {
                    Ok(kept) => kept,
                    Err(message) => {
                        this.status = message.into();
                        return;
                    }
                };
                this.set_mode(Mode::Filtered {
                    kept: std::sync::Arc::new(kept),
                });
                this.status = format!(
                    "Showing {} matching",
                    bookie_gpui::counts::count_noun(this.dataset_count(), "row", "rows")
                );
            },
        );
    }

    pub(crate) fn clear_filter(&mut self, cx: &mut Context<Self>) {
        if self.review_staged_row(None, cx) {
            return;
        }
        self.invalidate_scans();
        let filter = self.update_filters(cx, |filters| {
            filters.cursor = MatchCursor::default();
            filters.filter.clone()
        });
        filter.update(cx, |filter, cx| filter.set_content_quiet("", cx));
        self.set_mode(Mode::All);
        self.status.clear();
    }

    pub(crate) fn compare(&mut self, keyed: bool, cx: &mut Context<Self>) {
        if matches!(self.tabs.current(), Tab::Query) && self.run_tabs.slots.is_empty() {
            return;
        }
        let source = self.grid.source.clone();
        self.status = "Comparing…".into();
        self.begin_background(
            Work::Scan,
            cx,
            move |cancel| source.compare(keyed, &cancel),
            |this, result| match result {
                Ok(diff) => {
                    this.status.clear();
                    this.grid.selection = None;
                    this.grid.compare = Some(std::sync::Arc::new(diff));
                }
                Err(message) => this.status = message.into(),
            },
        );
    }
}
