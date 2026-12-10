use gpui::{TestAppContext, px, size};
use gpui_kit::test::{TestQueryExt, TestWindowExt};

#[gpui::test]
fn clicking_a_palette_action_executes_it_and_closes_the_palette(cx: &mut TestAppContext) {
    let (view, cx) = crate::ui_tests::open(cx);
    cx.simulate_keystrokes("ctrl-shift-p");
    view.read_with(cx, |view, _| assert!(view.palette.open));
    cx.simulate_input("last page");
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert!(view.palette.open));
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |view, cx| {
        let shown = view.palette_shown(cx);
        assert_eq!(shown.len(), 1);
        assert_eq!(view.palette_actions(cx)[shown[0]].label, "Go to last page");
    });
    let action = cx
        .debug_bounds("palette-command-row-0")
        .expect("palette action is visible");
    cx.simulate_click(action.center(), Default::default());
    cx.run_until_parked();

    view.read_with(cx, |view, cx| {
        assert!(!view.palette.open);
        assert!(view.grid(cx).pager.page() > 0);
    });
}

#[gpui::test]
fn command_palette_filters_group_headings_and_keyboard_skips_them(cx: &mut TestAppContext) {
    let (view, cx) = crate::ui_tests::open(cx);
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    let all_groups = view.read_with(cx, |view, cx| {
        let actions = view.palette_actions(cx);
        view.palette_shown(cx)
            .iter()
            .map(|index| bookie_gpui::palette::group(actions[*index].id))
            .fold(Vec::new(), |mut groups, group| {
                if groups.last() != Some(&group) {
                    groups.push(group);
                }
                groups
            })
    });
    assert_eq!(all_groups, bookie_gpui::palette::GROUPS);

    cx.simulate_input("new");
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));

    let (groups, group_scores) = view.read_with(cx, |view, cx| {
        let actions = view.palette_actions(cx);
        let shown = view.palette_shown(cx);
        let groups: Vec<_> = shown
            .iter()
            .map(|index| bookie_gpui::palette::group(actions[*index].id))
            .fold(Vec::new(), |mut groups, group| {
                if groups.last() != Some(&group) {
                    groups.push(group);
                }
                groups
            });
        let scores = groups
            .iter()
            .map(|group_name| {
                shown
                    .iter()
                    .filter_map(|index| {
                        let action = &actions[*index];
                        (bookie_gpui::palette::group(action.id) == *group_name)
                            .then(|| bookie_gpui::palette::fuzzy_score("new", &action.label))
                    })
                    .max()
                    .unwrap_or(0)
            })
            .collect::<Vec<_>>();
        (groups, scores)
    });
    assert!(
        group_scores.windows(2).all(|pair| pair[0] >= pair[1]),
        "groups follow their best match scores: {group_scores:?}"
    );
    assert!(groups.contains(&"Query"));
    assert!(groups.contains(&"Connection"));
    assert!(groups.len() < bookie_gpui::palette::GROUPS.len());
    for group in bookie_gpui::palette::GROUPS {
        let selector: &'static str = Box::leak(format!("palette-group-header-{group}").into_boxed_str());
        assert_eq!(cx.debug_bounds(selector).is_some(), groups.contains(&group));
    }
    let first_group_header: &'static str = Box::leak(format!("palette-group-header-{}", groups[0]).into_boxed_str());
    let header = cx
        .debug_bounds(first_group_header)
        .expect("matching group heading is visible");
    let first = cx
        .debug_bounds("palette-command-row-0")
        .expect("first command is visible");
    assert!(header.bottom() <= first.origin.y, "heading precedes its commands");

    let next_group_selection = view.read_with(cx, |view, cx| {
        let shown = view.palette_shown(cx);
        let actions = view.palette_actions(cx);
        let first_group = bookie_gpui::palette::group(actions[shown[0]].id);
        shown
            .iter()
            .position(|index| bookie_gpui::palette::group(actions[*index].id) != first_group)
            .expect("filtered results include a later group")
    });
    for _ in 0..next_group_selection {
        cx.simulate_keystrokes("down");
    }
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.palette.index, next_group_selection);
        let shown = view.palette_shown(cx);
        let actions = view.palette_actions(cx);
        assert_eq!(
            bookie_gpui::palette::group(actions[shown[view.palette.index]].id),
            groups[1]
        );
    });
}

#[gpui::test]
fn palette_outside_click_dismisses_without_opening_the_covered_dropdown(cx: &mut TestAppContext) {
    let (view, cx) = crate::ui_tests::open(cx);
    cx.simulate_resize(size(px(900.0), px(760.0)));
    let trigger = cx.update(|window, _| window.find_by_label("Import or export connections").bounds());
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.run_until_parked();

    cx.simulate_click(trigger.center(), Default::default());
    cx.run_until_parked();

    view.read_with(cx, |view, _| assert!(!view.palette.open));
    cx.update(|window, _| assert!(window.try_find_by_label("Import…").is_none()));

    cx.simulate_click(trigger.center(), Default::default());
    cx.run_until_parked();
    let item = cx.update(|window, _| window.find_by_label("Import…").bounds());
    assert!(item.origin.x >= px(0.0));
    assert!(item.origin.x + item.size.width <= px(900.0));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, _| assert!(window.try_find_by_label("Import…").is_none()));

    cx.simulate_resize(size(px(800.0), px(760.0)));
    cx.run_until_parked();
    let trigger = cx.update(|window, _| window.find_by_label("Import or export connections").bounds());
    cx.simulate_click(trigger.center(), Default::default());
    cx.run_until_parked();
    let item = cx.update(|window, _| window.find_by_label("Import…").bounds());
    assert!(item.origin.x >= px(0.0));
    assert!(item.origin.x + item.size.width <= px(800.0));
    assert!(item.origin.y >= px(0.0));
    assert!(item.origin.y + item.size.height <= px(760.0));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, _| assert!(window.try_find_by_label("Import…").is_none()));
}

#[gpui::test]
fn opening_the_palette_closes_an_open_import_export_dropdown(cx: &mut TestAppContext) {
    let (view, cx) = crate::ui_tests::open(cx);
    let trigger = cx.update(|window, _| window.find_by_label("Import or export connections").bounds());
    cx.simulate_click(trigger.center(), Default::default());
    cx.run_until_parked();
    cx.update(|window, _| window.find_by_label("Import…"));

    cx.simulate_keystrokes("ctrl-shift-p");
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));

    view.read_with(cx, |view, _| assert!(view.palette.open));
    cx.update(|window, _| assert!(window.try_find_by_label("Import…").is_none()));

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert!(!view.palette.open));
    cx.update(|window, _| {
        assert!(window.try_find_by_label("Import or export connections").is_some());
        assert!(window.try_find_by_label("Import…").is_none());
    });
}

#[gpui::test]
fn opening_the_palette_closes_an_open_query_file_dropdown(cx: &mut TestAppContext) {
    let (view, cx) = crate::ui_tests::open(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));

    let trigger = cx.debug_bounds("query-file-menu").expect("query File menu is visible");
    cx.simulate_click(trigger.center(), Default::default());
    cx.run_until_parked();
    cx.update(|window, _| assert!(window.try_find_by_label("Open SQL file…").is_some()));

    cx.simulate_keystrokes("ctrl-shift-p");
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));

    view.read_with(cx, |view, _| assert!(view.palette.open));
    cx.update(|window, _| assert!(window.try_find_by_label("Open SQL file…").is_none()));
    assert!(cx.debug_bounds("palette-surface").is_some());

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |view, _| assert!(!view.palette.open));
    cx.update(|window, _| assert!(window.try_find_by_label("Open SQL file…").is_none()));

    let trigger = cx.debug_bounds("query-file-menu").expect("query File menu is visible");
    cx.simulate_click(trigger.center(), Default::default());
    cx.run_until_parked();
    cx.update(|window, _| assert!(window.try_find_by_label("Open SQL file…").is_some()));
}

#[gpui::test]
fn the_palette_stops_above_the_status_bar_in_a_short_window(cx: &mut TestAppContext) {
    let (_view, cx) = crate::ui_tests::open(cx);
    cx.simulate_resize(size(px(900.0), px(420.0)));
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    let surface = cx.debug_bounds("palette-surface").expect("the palette is drawn");
    let limit = px(420.0 - crate::chrome::STATUS_HEIGHT - bookie_gpui::theme::size::PALETTE_TOP / 2.0);
    assert!(
        surface.origin.y + surface.size.height <= limit,
        "palette bottom {:?} passes {limit:?}",
        surface.origin.y + surface.size.height
    );
}

#[gpui::test]
fn window_shortcuts_do_not_run_behind_an_open_dialog(cx: &mut TestAppContext) {
    let (view, cx) = crate::ui_tests::open(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.run_until_parked();
    let tabs = view.read_with(cx, |view, _| view.tabs.items.clone());
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_connection_dialog(cx)));
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    cx.simulate_keystrokes("ctrl-w ctrl-t ctrl-shift-p");
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.connection_form.open);
        assert_eq!(view.tabs.items, tabs, "no tab was closed or opened behind the dialog");
        assert!(!view.palette.open);
    });
}

#[gpui::test]
fn an_empty_palette_shows_recent_commands_under_a_recent_heading_before_the_groups(cx: &mut TestAppContext) {
    let (view, cx) = crate::ui_tests::open(cx);
    view.update(cx, |view, _| view.palette.recent = vec!["theme"]);
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));

    view.read_with(cx, |view, cx| {
        let shown = view.palette_shown(cx);
        assert_eq!(view.palette_actions(cx)[shown[0]].id, "theme");
        assert_eq!(
            shown
                .iter()
                .filter(|index| view.palette_actions(cx)[**index].id == "theme")
                .count(),
            1
        );
    });
    let recent = cx
        .debug_bounds("palette-group-header-Recent")
        .expect("recent heading is visible");
    let first = cx
        .debug_bounds("palette-command-row-0")
        .expect("first command is visible");
    assert!(
        recent.bottom() <= first.origin.y,
        "recent heading precedes the recent command"
    );
    let table = cx
        .debug_bounds("palette-group-header-Table")
        .expect("groups follow the recent section");
    assert!(first.bottom() <= table.origin.y);

    cx.simulate_input("theme");
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(
        cx.debug_bounds("palette-group-header-Recent").is_none(),
        "search results drop the recent section"
    );
}
