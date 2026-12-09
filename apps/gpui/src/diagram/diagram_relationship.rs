use bookie_app_services::er_diagram::DiagramTable;
use bookie_core::{ForeignKeyInfo, TableInfo};
use gpui_kit::component::menu::DropdownMenu as _;

use crate::diagram_ui::DiagramView;
use crate::surfaces::{Bar, ButtonKind, compact_button, select_button};
use crate::*;

pub(crate) struct RelationshipDraft {
    source: TableInfo,
    name: Entity<TextInput>,
    target: Option<usize>,
    source_column: Option<usize>,
    target_column: Option<usize>,
    pairs: Vec<(usize, usize)>,
}

#[derive(Clone, Copy)]
enum Choice {
    Target,
    SourceColumn,
    TargetColumn,
}

fn relationship_choice(
    id: &'static str,
    label: &'static str,
    selected: Option<usize>,
    options: Vec<String>,
    choice: Choice,
    cx: &mut Context<GridView>,
) -> impl IntoElement {
    let title = selected
        .and_then(|index| options.get(index).cloned())
        .unwrap_or_else(|| label.into());
    let theme = Theme::current(cx);
    let options: Vec<(gpui::SharedString, usize)> = options
        .into_iter()
        .enumerate()
        .map(|(index, option)| (option.into(), index))
        .collect();
    let owner = cx.entity().downgrade();
    select_button(id, Some(&title), label, Bar::Compact, theme)
        .max_w_full()
        .dropdown_menu(move |menu, _, _| {
            let owner = owner.clone();
            crate::menus::select(menu, &options, selected.as_ref(), move |index, _, cx| {
                let _ = owner.update(cx, |this, cx| this.choose_relationship_option(choice, index, cx));
            })
        })
}

fn target_id(table: &DiagramTable) -> TableInfo {
    TableInfo {
        schema: table.schema.clone(),
        name: table.name.clone(),
    }
}

impl GridView {
    pub(crate) fn begin_diagram_relationship(&mut self, source: TableInfo, cx: &mut Context<Self>) {
        if self.transaction_open() {
            self.status = "Finish the transaction before editing relationships".into();
            cx.notify();
            return;
        }
        let name = cx.new(|cx| TextInput::new("Foreign key name", cx));
        self.search.diagram.draft_focus = Some(name.clone());
        self.search.diagram.relationship = Some(RelationshipDraft {
            source,
            name,
            target: None,
            source_column: None,
            target_column: None,
            pairs: Vec::new(),
        });
        cx.notify();
    }

    fn choose_relationship_option(&mut self, choice: Choice, index: usize, cx: &mut Context<Self>) {
        let Some(draft) = &mut self.search.diagram.relationship else {
            return;
        };
        match choice {
            Choice::Target => {
                if draft.target != Some(index) {
                    draft.pairs.clear();
                    draft.target_column = None;
                }
                draft.target = Some(index);
            }
            Choice::SourceColumn => draft.source_column = Some(index),
            Choice::TargetColumn => draft.target_column = Some(index),
        }
        cx.notify();
    }

    fn add_relationship_pair(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = &mut self.search.diagram.relationship else {
            return;
        };
        let (Some(source), Some(target)) = (draft.source_column, draft.target_column) else {
            return;
        };
        if draft
            .pairs
            .iter()
            .any(|(left, right)| *left == source || *right == target)
        {
            self.status = "A foreign key column can only be paired once".into();
        } else {
            draft.pairs.push((source, target));
            draft.source_column = None;
            draft.target_column = None;
        }
        cx.notify();
    }

    pub(crate) fn prepare_diagram_relationship(&mut self, cx: &mut Context<Self>) {
        let state = &self.search.diagram;
        let (Some(view), Some(draft)) = (&state.view, &state.relationship) else {
            return;
        };
        let Some(source) = view
            .diagram
            .position_of(draft.source.schema.as_deref(), &draft.source.name)
        else {
            return;
        };
        let Some(target) = draft.target.and_then(|index| view.diagram.tables.get(index)) else {
            return;
        };
        let name = draft.name.read(cx).content().trim();
        if name.is_empty() || draft.pairs.is_empty() {
            self.status = "Name the foreign key and add at least one column pair".into();
            cx.notify();
            return;
        }
        let mut columns = Vec::new();
        let mut ref_columns = Vec::new();
        for &(left, right) in &draft.pairs {
            let (Some(left), Some(right)) = (view.diagram.tables[source].columns.get(left), target.columns.get(right))
            else {
                return;
            };
            columns.push(left.name.clone());
            ref_columns.push(right.name.clone());
        }
        let key = ForeignKeyInfo {
            name: name.into(),
            columns,
            ref_schema: target.schema.clone(),
            ref_table: target.name.clone(),
            ref_columns,
            on_delete: None,
            on_update: None,
        };
        let source = draft.source.clone();
        self.review_diagram_foreign_key(source, key, cx);
    }

    pub(crate) fn diagram_relationship_editor(
        &self,
        view: &DiagramView,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let draft = self.search.diagram.relationship.as_ref()?;
        let source = &view.diagram.tables[view
            .diagram
            .position_of(draft.source.schema.as_deref(), &draft.source.name)?];
        let target = draft.target.and_then(|index| view.diagram.tables.get(index));
        let mut editor = div()
            .id("diagram-relationship-draft")
            .flex()
            .flex_col()
            .gap_2()
            .min_h_0()
            .overflow_y_scroll()
            .child(div().child(format!("Foreign key from {}", table_label(&draft.source))))
            .child(draft.name.clone())
            .child(relationship_choice(
                "relationship-target",
                "Referenced table",
                draft.target,
                view.diagram
                    .tables
                    .iter()
                    .map(|table| table_label(&target_id(table)))
                    .collect(),
                Choice::Target,
                cx,
            ));
        if let Some(target) = target {
            editor = editor.child(self.relationship_columns(draft, source, target, theme, cx));
        }
        Some(
            editor.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        compact_button(ButtonKind::Primary, "review-diagram-relationship", "Review SQL", theme)
                            .on_click(cx.listener(|this, _, _, cx| this.prepare_diagram_relationship(cx))),
                    )
                    .child(
                        compact_button(ButtonKind::Ghost, "cancel-diagram-relationship", "Cancel", theme).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.search.diagram.relationship = None;
                                cx.notify();
                            }),
                        ),
                    ),
            ),
        )
    }

    fn relationship_columns(
        &self,
        draft: &RelationshipDraft,
        source: &DiagramTable,
        target: &DiagramTable,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .children(draft.pairs.iter().enumerate().filter_map(|(index, &(left, right))| {
                let (left, right) = (source.columns.get(left)?, target.columns.get(right)?);
                Some(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            crate::surfaces::truncated(
                                ("relationship-pair", index),
                                format!("{} → {}", left.name, right.name),
                            )
                            .flex_1(),
                        )
                        .child(
                            compact_button(ButtonKind::Ghost, ("remove-column-pair", index), "Remove", theme).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    if let Some(draft) = &mut this.search.diagram.relationship
                                        && index < draft.pairs.len()
                                    {
                                        draft.pairs.remove(index);
                                        cx.notify();
                                    }
                                }),
                            ),
                        ),
                )
            }))
            .child(relationship_choice(
                "relationship-source-column",
                "Source column",
                draft.source_column,
                source.columns.iter().map(|column| column.name.clone()).collect(),
                Choice::SourceColumn,
                cx,
            ))
            .child(relationship_choice(
                "relationship-target-column",
                "Referenced column",
                draft.target_column,
                target.columns.iter().map(|column| column.name.clone()).collect(),
                Choice::TargetColumn,
                cx,
            ))
            .child(
                compact_button(ButtonKind::Ghost, "add-column-pair", "Add column pair", theme)
                    .on_click(cx.listener(|this, _, _, cx| this.add_relationship_pair(cx))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::save_ui_tests::{saving_view, settle_saving};
    use crate::text_input;
    use crate::ui_tests::test_kit::orders;
    use gpui_kit::test::{TestQueryExt, TestWindowExt};

    fn click_control(cx: &mut gpui::VisualTestContext, id: &'static str) {
        let bounds = cx.debug_bounds(id).expect(id);
        cx.simulate_click(bounds.center(), Default::default());
        cx.run_until_parked();
    }

    fn choose_option(cx: &mut gpui::VisualTestContext, control: &'static str, option: &str) {
        click_control(cx, control);
        let bounds = cx.update(|window, _| {
            window
                .find_all_by_role(gpui::Role::MenuItem)
                .into_iter()
                .find(|item| item.label() == Some(option))
                .unwrap_or_else(|| panic!("missing menu option {option:?}"))
                .bounds()
        });
        cx.simulate_click(bounds.center(), Default::default());
        cx.run_until_parked();
    }

    fn relationship_pairs(view: &gpui::Entity<GridView>, cx: &mut gpui::VisualTestContext) -> Vec<(String, String)> {
        view.read_with(cx, |view, _| {
            let state = &view.search.diagram;
            let diagram = &state.view.as_ref().expect("diagram").diagram;
            let draft = state.relationship.as_ref().expect("relationship draft");
            let source = &diagram.tables[diagram
                .position_of(draft.source.schema.as_deref(), &draft.source.name)
                .expect("source table")];
            let target = &diagram.tables[draft.target.expect("target table")];
            draft
                .pairs
                .iter()
                .map(|&(source, target)| (source, target))
                .map(|(source_index, target_index)| {
                    (
                        source.columns[source_index].name.clone(),
                        target.columns[target_index].name.clone(),
                    )
                })
                .collect()
        })
    }

    #[gpui::test]
    fn relationship_review_keeps_the_diagram_and_does_not_replace_the_active_load(cx: &mut gpui::TestAppContext) {
        let path = orders();
        let (view, cx) = saving_view(cx, &path);
        let generation = cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.tabs.open_diagram();
                let generation = view.loads.generation;
                let source = TableInfo {
                    schema: None,
                    name: "customers".into(),
                };
                assert_ne!(&source, view.grid_table());
                view.review_diagram_foreign_key(
                    source,
                    ForeignKeyInfo {
                        name: "test_relationship".into(),
                        columns: vec!["id".into()],
                        ref_schema: None,
                        ref_table: "orders".into(),
                        ref_columns: vec!["id".into()],
                        on_delete: None,
                        on_update: None,
                    },
                    cx,
                );
                generation
            })
        });
        settle_saving(cx);
        view.read_with(cx, |view, _| {
            assert_eq!(view.loads.generation, generation);
            assert!(matches!(view.tabs.current(), Tab::Diagram));
            assert!(view.save.pending.is_none());
            assert!(view.status.contains("cannot add foreign keys"), "{}", view.status);
        });
    }

    #[gpui::test]
    fn relationship_editor_builds_composite_and_self_pairs_blocks_duplicates_and_cancel_keeps_sqlite_unchanged(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::ui_tests::{live_ui_tests::sqlite_fixture, test_kit::add_rooted_grid};
        use bookie_gpui::live::{LiveSession, Origin};
        use std::{sync::Arc, time::Instant};

        let fixture = sqlite_fixture(&[
            "CREATE TABLE orders (tenant_ref INTEGER, account_ref INTEGER, parent_tenant INTEGER, parent_account INTEGER, PRIMARY KEY (tenant_ref, account_ref))",
            "CREATE TABLE customers (tenant_key INTEGER, account_key INTEGER, PRIMARY KEY (tenant_key, account_key))",
        ]);
        let source = TableInfo {
            schema: None,
            name: "orders".into(),
        };
        let mut live = LiveSession::open(&Origin::File(fixture.0.clone())).expect("live session");
        Arc::get_mut(&mut live).expect("exclusive live session").writable = Some(uuid::Uuid::new_v4());
        let table = Arc::new(live.load_table(&source, 100).expect("load source table"));
        cx.update(text_input::bind_keys);
        let (view, cx) = add_rooted_grid(cx, move |window, cx| {
            let mut view = GridView::with_source(table.clone(), Instant::now(), window, cx);
            view.attach_live(table.clone(), cx);
            view
        });
        cx.update(|_, cx| view.update(cx, |view, cx| view.open_schema_diagram(cx)));
        crate::ui_tests::test_kit::until(&view, cx, "schema diagram", |view| {
            !view.search.diagram.loading && view.search.diagram.view.is_some()
        });

        view.update(cx, |view, cx| view.begin_diagram_relationship(source.clone(), cx));
        cx.update(|window, cx| window.render_frame(cx));
        choose_option(cx, "relationship-target", "customers");
        choose_option(cx, "relationship-source-column", "account_ref");
        choose_option(cx, "relationship-target-column", "account_key");
        click_control(cx, "add-column-pair");
        choose_option(cx, "relationship-source-column", "tenant_ref");
        choose_option(cx, "relationship-target-column", "tenant_key");
        click_control(cx, "add-column-pair");
        assert_eq!(
            relationship_pairs(&view, cx),
            [
                ("account_ref".into(), "account_key".into()),
                ("tenant_ref".into(), "tenant_key".into()),
            ]
        );

        choose_option(cx, "relationship-source-column", "account_ref");
        choose_option(cx, "relationship-target-column", "tenant_key");
        click_control(cx, "add-column-pair");
        assert_eq!(relationship_pairs(&view, cx).len(), 2);
        view.read_with(cx, |view, _| {
            assert!(view.status.contains("can only be paired once"), "{}", view.status);
        });

        click_control(cx, "review-diagram-relationship");
        view.read_with(cx, |view, _| {
            assert!(view.status.contains("Name the foreign key"), "{}", view.status);
            assert!(view.save.pending.is_none());
        });
        let name = view.read_with(cx, |view, _| {
            view.search.diagram.relationship.as_ref().expect("draft").name.clone()
        });
        name.update(cx, |input, cx| input.set_content("orders_customer_fk", cx));
        click_control(cx, "review-diagram-relationship");
        crate::ui_tests::test_kit::until(&view, cx, "SQLite FK planning", |view| !view.save.busy);
        view.read_with(cx, |view, _| {
            assert!(view.status.contains("cannot add foreign keys"), "{}", view.status);
            assert!(view.save.pending.is_none());
        });
        click_control(cx, "cancel-diagram-relationship");
        view.read_with(cx, |view, _| assert!(view.search.diagram.relationship.is_none()));

        view.update(cx, |view, cx| view.begin_diagram_relationship(source.clone(), cx));
        cx.update(|window, cx| window.render_frame(cx));
        choose_option(cx, "relationship-target", "orders");
        choose_option(cx, "relationship-source-column", "parent_account");
        choose_option(cx, "relationship-target-column", "account_ref");
        click_control(cx, "add-column-pair");
        choose_option(cx, "relationship-source-column", "parent_tenant");
        choose_option(cx, "relationship-target-column", "tenant_ref");
        click_control(cx, "add-column-pair");
        assert_eq!(
            relationship_pairs(&view, cx),
            [
                ("parent_account".into(), "account_ref".into()),
                ("parent_tenant".into(), "tenant_ref".into()),
            ]
        );
        click_control(cx, "cancel-diagram-relationship");

        let read = LiveSession::open(&Origin::File(fixture.0.clone()))
            .expect("reopen fixture")
            .schema_diagram(None, &tokio_util::sync::CancellationToken::new())
            .expect("read unchanged schema");
        let orders = read
            .reads
            .iter()
            .find(|table| table.name == "orders")
            .expect("orders table");
        assert!(
            orders.foreign_keys.is_empty(),
            "canceled drafts do not alter the database"
        );
    }
}
