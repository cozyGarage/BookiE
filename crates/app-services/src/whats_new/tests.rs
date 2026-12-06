use super::*;

const CHANGELOG: &str = "# Changelog\n\n## [Unreleased]\n\n## [0.3.0] - 2026-12-10\n\n### Added\n\n- Bookmarks.\n\n## [0.2.12] - 2026-11-29\n\n### Fixed\n\n- Something.\n";

#[test]
fn a_first_launch_stays_quiet_and_an_upgrade_shows_the_notes() {
    assert_eq!(decide(None, "0.3.0"), WhatsNewDecision::RememberQuietly);
    assert_eq!(decide(Some("  "), "0.3.0"), WhatsNewDecision::RememberQuietly);
    assert_eq!(decide(Some("0.2.12"), "0.3.0"), WhatsNewDecision::Show);
    assert_eq!(decide(Some("garbage"), "0.3.0"), WhatsNewDecision::Show);
}

#[test]
fn the_same_or_an_older_build_stays_quiet_and_an_unparseable_one_is_left_alone() {
    assert_eq!(decide(Some("0.3.0"), "0.3.0"), WhatsNewDecision::RememberQuietly);
    assert_eq!(decide(Some("0.3.1"), "0.3.0"), WhatsNewDecision::RememberQuietly);
    assert_eq!(decide(Some("0.2.12"), "0.3.0-dev"), WhatsNewDecision::LeaveAlone);
}

#[test]
fn the_notes_are_the_running_versions_section_only() {
    let notes = notes_for(CHANGELOG, "0.3.0").expect("notes");
    assert!(notes.starts_with("### Added"), "{notes}");
    assert!(notes.contains("Bookmarks"));
    assert!(!notes.contains("Something"));
}

#[test]
fn a_missing_or_empty_section_has_no_notes() {
    assert_eq!(notes_for(CHANGELOG, "0.9.9"), None);
    assert_eq!(notes_for(CHANGELOG, "nope"), None);
    assert_eq!(
        notes_for("## [Unreleased]\n\n## [0.3.0] - x\n\n## [0.2.0] - y\n", "0.3.0"),
        None
    );
}

#[test]
fn the_launched_version_round_trips_and_a_missing_or_broken_file_reads_as_none() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("nested").join("launch.json");
    assert_eq!(last_launched(&path), None);
    remember_launched(&path, "0.3.0").expect("write");
    assert_eq!(last_launched(&path).as_deref(), Some("0.3.0"));
    std::fs::write(&path, "not json").expect("overwrite");
    assert_eq!(last_launched(&path), None);
}
