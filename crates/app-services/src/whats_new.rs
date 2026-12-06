use crate::release_updates::ReleaseVersion;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhatsNewDecision {
    Show,
    RememberQuietly,
    LeaveAlone,
}

pub fn decide(stored: Option<&str>, running: &str) -> WhatsNewDecision {
    let Some(running) = ReleaseVersion::parse(running) else {
        return WhatsNewDecision::LeaveAlone;
    };
    let Some(stored) = stored.map(str::trim).filter(|value| !value.is_empty()) else {
        return WhatsNewDecision::RememberQuietly;
    };
    match ReleaseVersion::parse(stored) {
        Some(stored) if !running.is_newer_than(stored) => WhatsNewDecision::RememberQuietly,
        _ => WhatsNewDecision::Show,
    }
}

pub fn notes_for(changelog: &str, version: &str) -> Option<String> {
    let wanted = ReleaseVersion::parse(version)?;
    let mut lines = changelog.lines();
    lines.find(|line| heading_version(line) == Some(wanted))?;
    let body: Vec<&str> = lines.take_while(|line| !line.starts_with("## ")).collect();
    let text = body.join("\n");
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn heading_version(line: &str) -> Option<ReleaseVersion> {
    let rest = line.strip_prefix("## [")?;
    ReleaseVersion::parse(rest.split(']').next()?)
}

pub fn last_launched(path: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value.get("version")?.as_str().map(str::to_owned)
}

pub fn remember_launched(path: &std::path::Path, version: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, serde_json::json!({ "version": version }).to_string())?;
    std::fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests;
