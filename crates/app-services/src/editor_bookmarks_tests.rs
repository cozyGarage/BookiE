use super::*;

fn set(lines: &[u32]) -> BookmarkSet {
    BookmarkSet::restore(lines, 1000)
}

fn edit(start: (u32, u32), old_end: (u32, u32), new_end: (u32, u32)) -> EditSpan {
    EditSpan {
        start_row: start.0,
        start_column: start.1,
        old_end_row: old_end.0,
        old_end_column: old_end.1,
        new_end_row: new_end.0,
        new_end_column: new_end.1,
    }
}

#[test]
fn toggle_adds_then_removes_and_refuses_past_the_limit() {
    let mut marks = BookmarkSet::default();
    assert_eq!(marks.toggle(4), Toggled::Added);
    assert!(marks.contains(4));
    assert_eq!(marks.toggle(4), Toggled::Removed);
    assert!(marks.is_empty());
    for line in 0..MAX_BOOKMARKS as u32 {
        marks.toggle(line);
    }
    assert_eq!(marks.toggle(9999), Toggled::Full);
    assert_eq!(marks.len(), MAX_BOOKMARKS);
    assert_eq!(marks.toggle(0), Toggled::Removed);
}

#[test]
fn stepping_wraps_in_both_directions_and_skips_the_current_line() {
    let marks = set(&[2, 5, 9]);
    assert_eq!(marks.step(0, true), Some(2));
    assert_eq!(marks.step(2, true), Some(5));
    assert_eq!(marks.step(9, true), Some(2));
    assert_eq!(marks.step(5, false), Some(2));
    assert_eq!(marks.step(2, false), Some(9));
    assert_eq!(marks.step(0, false), Some(9));
    assert_eq!(marks.step(7, true), Some(9));
    assert_eq!(set(&[3]).step(3, true), None);
    assert_eq!(set(&[3]).step(3, false), None);
    assert_eq!(set(&[3]).step(1, false), Some(3));
    assert_eq!(BookmarkSet::default().step(0, true), None);
}

#[test]
fn clear_removes_every_bookmark() {
    let mut marks = set(&[1, 2, 3]);
    marks.clear();
    assert!(marks.is_empty());
}

#[test]
fn typing_inside_a_line_keeps_bookmarks_where_they_are() {
    let mut marks = set(&[1, 4]);
    marks.apply_edit(edit((1, 3), (1, 3), (1, 5)));
    assert_eq!(marks.to_lines(), [1, 4]);
}

#[test]
fn a_new_line_above_pushes_later_bookmarks_down() {
    let mut marks = set(&[1, 4]);
    marks.apply_edit(edit((2, 6), (2, 6), (3, 0)));
    assert_eq!(marks.to_lines(), [1, 5]);
}

#[test]
fn a_new_line_in_a_bookmarked_line_keeps_the_mark_on_its_first_half() {
    let mut marks = set(&[2]);
    marks.apply_edit(edit((2, 4), (2, 4), (3, 0)));
    assert_eq!(marks.to_lines(), [2]);
}

#[test]
fn pressing_enter_at_the_start_of_a_bookmarked_line_moves_the_mark_with_its_text() {
    let mut marks = set(&[2, 3]);
    marks.apply_edit(edit((2, 0), (2, 0), (3, 0)));
    assert_eq!(marks.to_lines(), [3, 4]);
}

#[test]
fn inserting_text_without_a_trailing_newline_at_line_start_keeps_the_mark() {
    let mut marks = set(&[2]);
    marks.apply_edit(edit((2, 0), (2, 0), (3, 1)));
    assert_eq!(marks.to_lines(), [2]);
}

#[test]
fn deleting_whole_lines_drops_their_bookmarks_and_pulls_later_ones_up() {
    let mut marks = set(&[1, 2, 3, 6]);
    marks.apply_edit(edit((2, 0), (4, 0), (2, 0)));
    assert_eq!(marks.to_lines(), [1, 4]);
}

#[test]
fn joining_lines_drops_the_bookmark_of_the_absorbed_line() {
    let mut marks = set(&[2, 3, 5]);
    marks.apply_edit(edit((2, 7), (3, 0), (2, 7)));
    assert_eq!(marks.to_lines(), [2, 4]);
}

#[test]
fn replacing_a_range_that_spans_lines_moves_later_bookmarks_by_the_net_change() {
    let mut marks = set(&[0, 1, 2, 8]);
    marks.apply_edit(edit((1, 2), (3, 4), (2, 1)));
    assert_eq!(marks.to_lines(), [0, 1, 7]);
}

#[test]
fn restore_drops_lines_past_the_document_and_caps_the_count() {
    let stored: Vec<u32> = (0..MAX_BOOKMARKS as u32 * 2).collect();
    assert_eq!(BookmarkSet::restore(&[0, 3, 4, 99], 5).to_lines(), [0, 3, 4]);
    assert_eq!(BookmarkSet::restore(&stored, u32::MAX).len(), MAX_BOOKMARKS);
}

#[test]
fn within_lists_only_the_bookmarks_in_the_visible_rows() {
    let marks = set(&[1, 4, 6, 9]);
    assert_eq!(marks.within(2..7).collect::<Vec<_>>(), [4, 6]);
    assert_eq!(marks.within(10..20).count(), 0);
}

#[test]
fn retaining_below_a_line_count_drops_marks_the_text_no_longer_reaches() {
    let mut marks = set(&[0, 2, 3, 8]);
    marks.retain_below(3);
    assert_eq!(marks.to_lines(), [0, 2]);
}

#[test]
fn persisted_lines_round_trip() {
    let marks = set(&[7, 1, 4]);
    assert_eq!(BookmarkSet::restore(&marks.to_lines(), 100), marks);
}
