use gpui::{Div, MouseButton, MouseDownEvent, Stateful};
use gpui_kit::component::menu::PopupMenu;

use crate::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TabClose {
    This,
    Others,
    ToTheRight,
}

pub(crate) fn tab_close_targets(len: usize, index: usize, mode: TabClose) -> Vec<usize> {
    let mut targets: Vec<usize> = match mode {
        TabClose::This => vec![index],
        TabClose::Others => (1..len).filter(|candidate| *candidate != index).collect(),
        TabClose::ToTheRight => (index + 1..len).collect(),
    };
    targets.retain(|candidate| *candidate > 0 && *candidate < len);
    targets.sort_unstable_by(|left, right| right.cmp(left));
    targets
}

impl GridView {
    pub(crate) fn with_tab_menu(&self, tab: Stateful<Div>, index: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        tab.on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, _: &MouseDownEvent, window, cx| this.open_tab_menu(index, window, cx)),
        )
    }

    pub(crate) fn open_tab_menu(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let len = self.tabs.items.len();
        let owner = cx.entity().downgrade();
        let entries = [
            ("Close tab", TabClose::This),
            ("Close other tabs", TabClose::Others),
            ("Close tabs to the right", TabClose::ToTheRight),
        ];
        let menu = PopupMenu::build(window, cx, move |mut menu, _, _| {
            for (label, mode) in entries {
                let enabled = !tab_close_targets(len, index, mode).is_empty();
                let owner = owner.clone();
                menu = menu.item(
                    crate::menus::item(label, None, None, false)
                        .disabled(!enabled)
                        .on_click(move |_, window, cx| {
                            let _ = owner.update(cx, |view, cx| view.close_tabs(index, mode, window, cx));
                        }),
                );
            }
            menu
        });
        self.show_row_menu(menu, window, cx);
    }

    pub(crate) fn close_tabs(&mut self, index: usize, mode: TabClose, window: &mut Window, cx: &mut Context<Self>) {
        self.row_menu = None;
        let anchor = self.tabs.items.get(index).cloned();
        let targets = tab_close_targets(self.tabs.items.len(), index, mode);
        if (targets.contains(&self.tabs.active) || (mode != TabClose::This && index != self.tabs.active))
            && self.review_before_leaving_table_row(None, window, cx)
        {
            cx.notify();
            return;
        }
        for target in targets {
            self.close_tab(target, cx);
        }
        if let Some(position) = anchor.and_then(|tab| self.tabs.items.iter().position(|item| *item == tab))
            && mode != TabClose::This
        {
            self.tabs.active = position;
            self.sync_grid_owner(cx);
        }
        self.show_current_table(window, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_targets_never_include_home_and_run_from_the_right() {
        assert_eq!(tab_close_targets(5, 2, TabClose::This), vec![2]);
        assert_eq!(tab_close_targets(5, 2, TabClose::Others), vec![4, 3, 1]);
        assert_eq!(tab_close_targets(5, 2, TabClose::ToTheRight), vec![4, 3]);
        assert!(tab_close_targets(5, 0, TabClose::This).is_empty(), "Home stays");
        assert_eq!(tab_close_targets(5, 0, TabClose::Others), vec![4, 3, 2, 1]);
        assert!(tab_close_targets(3, 2, TabClose::ToTheRight).is_empty());
        assert!(
            tab_close_targets(2, 1, TabClose::Others).is_empty(),
            "nothing else to close"
        );
    }

    #[gpui::test]
    fn close_others_keeps_home_and_the_chosen_tab_and_close_right_keeps_the_left(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.tabs.open_settings();
                view.tabs.open_history();
                view.tabs.open_query();
                assert!(view.tabs.items.len() >= 4, "{:?}", view.tabs.items);
                let chosen = view
                    .tabs
                    .items
                    .iter()
                    .position(|tab| *tab == Tab::History)
                    .expect("history tab");
                view.close_tabs(chosen, TabClose::Others, window, cx);
                assert_eq!(view.tabs.items.len(), 2, "{:?}", view.tabs.items);
                assert_eq!(view.tabs.items[0], Tab::Home);
                assert_eq!(view.tabs.items[1], Tab::History);
                assert_eq!(view.tabs.current(), &Tab::History);
            })
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.tabs.open_settings();
                view.tabs.open_query();
                view.close_tabs(1, TabClose::ToTheRight, window, cx);
                assert_eq!(view.tabs.items, vec![Tab::Home, Tab::History]);
            })
        });
    }
}
