use bookie_app_services::release_updates::{LatestRelease, ReleaseVersion};
use quick_xml::events::Event;
use quick_xml::reader::Reader;

pub(super) fn metainfo_release_notes(metainfo_xml: &str, version: &str) -> Option<String> {
    let target = ReleaseVersion::parse(version)?;
    let needle = format!("version=\"{}\"", target.display());
    let release_start = metainfo_xml.find(&needle)?;
    let after_attr = &metainfo_xml[release_start..];
    let block_start = after_attr.find("<description>")?;
    let block = &after_attr[block_start..];
    let inner_start = "<description>".len();
    let inner_end = block.find("</description>")?;
    let markup = block[inner_start..inner_end].trim();
    (!markup.is_empty()).then(|| markup.to_owned())
}

pub(super) fn metainfo_release_notes_text(metainfo_xml: &str, version: &str) -> Option<String> {
    let markup = metainfo_release_notes(metainfo_xml, version)?;
    let mut reader = Reader::from_str(&markup);
    let mut notes = String::new();
    loop {
        match reader.read_event().ok()? {
            Event::Start(element) => append_release_tag(element.local_name().as_ref(), &mut notes),
            Event::Empty(element) => append_release_tag(element.local_name().as_ref(), &mut notes),
            Event::End(element) => append_release_tag_end(element.local_name().as_ref(), &mut notes),
            Event::Text(text) => notes.push_str(&text),
            Event::GeneralRef(reference) => notes.push(release_entity(&reference)?),
            Event::CData(text) => notes.push_str(&text),
            Event::Eof => return normalize_release_notes(notes),
            _ => {}
        }
    }
}

fn release_entity(reference: &quick_xml::events::BytesRef<'_>) -> Option<char> {
    if let Some(character) = reference.resolve_char_ref().ok()? {
        return Some(character);
    }
    match &**reference {
        "amp" => Some('&'),
        "apos" => Some('\''),
        "gt" => Some('>'),
        "lt" => Some('<'),
        "quot" => Some('"'),
        _ => None,
    }
}

fn append_release_tag(tag: &str, notes: &mut String) {
    match tag {
        "p" | "ul" | "ol" => append_newline(notes),
        "li" => {
            append_newline(notes);
            notes.push_str("• ");
        }
        "br" => append_newline(notes),
        _ => {}
    }
}

fn append_release_tag_end(tag: &str, notes: &mut String) {
    if matches!(tag, "p" | "li" | "ul" | "ol") {
        append_newline(notes);
    }
}

fn append_newline(notes: &mut String) {
    if !notes.is_empty() && !notes.ends_with('\n') {
        notes.push('\n');
    }
}

fn normalize_release_notes(notes: String) -> Option<String> {
    let lines = notes
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WhatsNewDecision {
    Show,
    SkipAndRemember,
    SkipKeepStored,
}

pub(super) fn should_show_whats_new(stored: Option<&str>, running: &str) -> WhatsNewDecision {
    let Some(running_version) = ReleaseVersion::parse(running) else {
        return WhatsNewDecision::SkipKeepStored;
    };
    let Some(stored_raw) = stored.map(str::trim).filter(|value| !value.is_empty()) else {
        return WhatsNewDecision::Show;
    };
    let Some(stored_version) = ReleaseVersion::parse(stored_raw) else {
        return WhatsNewDecision::Show;
    };
    if running_version.is_newer_than(stored_version) {
        WhatsNewDecision::Show
    } else {
        WhatsNewDecision::SkipAndRemember
    }
}

pub(super) fn should_show_update_banner(running: &str, latest: &LatestRelease, dismissed: Option<&str>) -> bool {
    let Some(running_version) = ReleaseVersion::parse(running) else {
        return false;
    };
    if !latest.version.is_newer_than(running_version) {
        return false;
    }
    let Some(dismissed_raw) = dismissed.map(str::trim).filter(|value| !value.is_empty()) else {
        return true;
    };
    let Some(dismissed_version) = ReleaseVersion::parse(dismissed_raw) else {
        return true;
    };
    latest.version.is_newer_than(dismissed_version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metainfo_notes_extract_the_matching_release_markup() {
        let xml = r#"
        <releases>
          <release version="0.2.7" type="stable" date="2026-11-12">
            <description><p>Release after 0.2.6: notes for seven.</p></description>
          </release>
          <release version="0.2.6" type="stable" date="2026-11-10">
            <description><p>Older.</p></description>
          </release>
        </releases>
        "#;
        assert_eq!(
            metainfo_release_notes(xml, "0.2.7").as_deref(),
            Some("<p>Release after 0.2.6: notes for seven.</p>")
        );
        assert_eq!(metainfo_release_notes(xml, "0.9.9"), None);
    }

    #[test]
    fn metainfo_notes_text_renders_blocks_and_decodes_entities() {
        let xml = r#"<releases><release version="0.2.7"><description><p>A &amp; B</p><ul><li>First</li><li>Second <a href="https://example.test">docs</a></li></ul><p>Done</p></description></release></releases>"#;
        assert_eq!(
            metainfo_release_notes_text(xml, "0.2.7").as_deref(),
            Some("A & B\n• First\n• Second docs\nDone")
        );
    }
    #[test]
    fn first_launch_and_upgrades_show_whats_new_once() {
        assert_eq!(should_show_whats_new(None, "0.2.7"), WhatsNewDecision::Show);
        assert_eq!(should_show_whats_new(Some(""), "0.2.7"), WhatsNewDecision::Show);
        assert_eq!(should_show_whats_new(Some("0.2.6"), "0.2.7"), WhatsNewDecision::Show);
        assert_eq!(
            should_show_whats_new(Some("0.2.7"), "0.2.7"),
            WhatsNewDecision::SkipAndRemember
        );
        assert_eq!(
            should_show_whats_new(Some("0.2.8"), "0.2.7"),
            WhatsNewDecision::SkipAndRemember
        );
    }
    #[test]
    fn update_banner_respects_dismissed_version() {
        let latest = LatestRelease {
            version: ReleaseVersion::parse("0.2.8").expect("parse"),
            tag_name: "linux-v0.2.8".into(),
            html_url: "https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.8".into(),
            body: String::new(),
        };
        assert!(should_show_update_banner("0.2.7", &latest, None));
        assert!(!should_show_update_banner("0.2.7", &latest, Some("0.2.8")));
        assert!(should_show_update_banner("0.2.7", &latest, Some("0.2.7")));
        assert!(!should_show_update_banner("0.2.8", &latest, None));
    }
}
