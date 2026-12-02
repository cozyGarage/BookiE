use super::*;

#[gpui::test]
fn the_palette_action_opens_the_notes_and_closing_remembers_the_version(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::ui_tests::open(cx);
    view.read_with(cx, |view, _| {
        assert!(view.palette_actions().iter().any(|action| action.id == "whats-new"));
        assert!(view.whats_new.is_none());
    });
    cx.update(|window, cx| view.update(cx, |view, cx| view.run_palette_id("whats-new", window, cx)));
    view.read_with(cx, |view, _| {
        let shown = view.whats_new.as_ref().expect("the dialog opens");
        assert!(!shown.notes.is_empty());
        assert_eq!(view.top_surface(), Some(crate::ui::keys::Surface::WhatsNew));
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.close_top_surface(cx)));
    view.read_with(cx, |view, _| assert!(view.whats_new.is_none()));
    let remembered = last_launched(&launch_file().expect("path"));
    assert_eq!(remembered.as_deref(), Some(RUNNING_VERSION));
}

#[test]
fn a_version_without_a_changelog_section_still_gets_a_heading() {
    assert_eq!(notes_or_fallback("9.9.9"), "BookiE 9.9.9");
}

#[test]
fn headings_lose_their_markdown_hashes() {
    assert_eq!(
        plain_headings("### Added\n- one\n\n### Fixed\n- two"),
        "Added\n- one\n\nFixed\n- two"
    );
}
