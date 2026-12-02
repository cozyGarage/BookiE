use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use serde::{Deserialize, Serialize};

use super::config_io::xdg_config_path;
use super::state_file::StateFile;

const FILE: &str = "sql_snippets.json";
pub const MAX_SNIPPETS: usize = 200;
pub const MAX_NAME_CHARS: usize = 48;
pub const MAX_BODY_BYTES: usize = 16 * 1024;
pub const MAX_IMPORT_BYTES: usize = 4 * 1024 * 1024;
const EXPORT_VERSION: u32 = 1;

type SnippetStateFile = StateFile<HashMap<String, Snippet>>;
type OpenStores = Mutex<HashMap<PathBuf, Weak<SnippetStateFile>>>;

static OPEN_STORES: OnceLock<OpenStores> = OnceLock::new();

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    pub name: String,
    pub body: String,
}

#[derive(Serialize, Deserialize)]
struct SnippetFile {
    version: u32,
    snippets: Vec<Snippet>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum EditorBody {
    Text(String),
    Lines(Vec<String>),
}

#[derive(Deserialize)]
struct EditorSnippet {
    body: EditorBody,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expansion {
    pub text: String,
    pub cursor: usize,
    pub tab_stops: Vec<TabStop>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabStop {
    pub index: usize,
    pub ranges: Vec<Range<usize>>,
}

#[derive(Clone)]
pub struct SnippetStore {
    file: Arc<SnippetStateFile>,
}

impl SnippetStore {
    pub fn open() -> Option<Self> {
        Some(Self::load_at(xdg_config_path(FILE)?))
    }

    pub fn load_at(path: std::path::PathBuf) -> Self {
        let stores = OPEN_STORES.get_or_init(|| Mutex::new(HashMap::new()));
        let mut stores = stores.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(file) = stores.get(&path).and_then(Weak::upgrade) {
            return Self { file };
        }
        let file = Arc::new(StateFile::load(path.clone()));
        stores.insert(path, Arc::downgrade(&file));
        Self { file }
    }

    pub fn flush(&self) -> Result<(), String> {
        self.file.flush()
    }

    pub fn list(&self) -> Vec<Snippet> {
        self.checked_list().unwrap_or_default()
    }

    fn checked_list(&self) -> Result<Vec<Snippet>, String> {
        let mut snippets = self.file.read_checked(|map| {
            map.iter()
                .filter(|(key, snippet)| is_valid(key, snippet))
                .map(|(_, snippet)| snippet.clone())
                .collect::<Vec<_>>()
        })?;
        snippets.sort_by_key(|snippet| snippet.name.to_lowercase());
        Ok(snippets)
    }

    pub fn get(&self, name: &str) -> Option<Snippet> {
        let key = valid_name(name)?.to_lowercase();
        self.file
            .read(|map| map.get(&key).filter(|snippet| is_valid(&key, snippet)).cloned())?
    }

    pub fn save(&self, name: &str, body: &str) -> Result<(), String> {
        let name = valid_name(name).ok_or_else(|| "Choose a name of 1 to 48 characters.".to_string())?;
        if body.trim().is_empty() || body.len() > MAX_BODY_BYTES {
            return Err("A snippet needs text and at most 16 KiB of it.".into());
        }
        expand(body).map_err(|error| format!("The snippet has an invalid placeholder: {error}"))?;
        let key = name.to_lowercase();
        let snippet = Snippet {
            name,
            body: body.to_string(),
        };
        self.file.update_checked(
            |map| {
                if !map.contains_key(&key) && map.len() >= MAX_SNIPPETS {
                    return Err("There is already the maximum number of snippets.".into());
                }
                Ok((key, snippet))
            },
            |map, (key, snippet)| {
                map.insert(key, snippet);
            },
        )
    }

    pub fn delete(&self, name: &str) -> Result<bool, String> {
        let key = valid_name(name)
            .ok_or_else(|| "Choose a snippet to delete.".to_string())?
            .to_lowercase();
        let mut removed = false;
        self.file.update(|map| removed = map.remove(&key).is_some())?;
        Ok(removed)
    }
}

impl SnippetStore {
    pub fn export_json(&self) -> Result<(String, usize), String> {
        let file = SnippetFile {
            version: EXPORT_VERSION,
            snippets: self.checked_list()?,
        };
        let json = serde_json::to_string_pretty(&file).map_err(|error| error.to_string())?;
        Ok((json, file.snippets.len()))
    }

    pub fn import_json(&self, text: &str) -> Result<usize, String> {
        let incoming = parse_import(text)?;
        let mut keys = Vec::with_capacity(incoming.len());
        for (index, snippet) in incoming.iter().enumerate() {
            let key = valid_name(&snippet.name)
                .ok_or_else(|| format!("entry {} needs a name of 1 to {MAX_NAME_CHARS} characters", index + 1))?
                .to_lowercase();
            if snippet.body.trim().is_empty() || snippet.body.len() > MAX_BODY_BYTES {
                return Err(format!("entry {} needs text and at most 16 KiB of it", index + 1));
            }
            expand(&snippet.body)
                .map_err(|error| format!("entry {} has an invalid placeholder: {error}", index + 1))?;
            if keys.contains(&key) {
                return Err(format!("the name {} appears twice", snippet.name.trim()));
            }
            keys.push(key);
        }
        let count = incoming.len();
        self.file.update_checked(
            |map| {
                let total = map.len() + keys.iter().filter(|key| !map.contains_key(*key)).count();
                if total > MAX_SNIPPETS {
                    return Err(format!(
                        "the import would make {total} snippets; the limit is {MAX_SNIPPETS}"
                    ));
                }
                Ok((count, keys, incoming))
            },
            |map, (count, keys, incoming)| {
                for (key, snippet) in keys.into_iter().zip(incoming) {
                    let name = snippet.name.trim().to_string();
                    map.insert(
                        key,
                        Snippet {
                            name,
                            body: snippet.body,
                        },
                    );
                }
                count
            },
        )
    }
}

fn parse_import(text: &str) -> Result<Vec<Snippet>, String> {
    if text.len() > MAX_IMPORT_BYTES {
        return Err(format!(
            "the file is larger than {} MiB",
            MAX_IMPORT_BYTES / (1024 * 1024)
        ));
    }
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|error| format!("the file is not valid JSON: {error}"))?;
    if value.get("version").is_some() {
        let file: SnippetFile =
            serde_json::from_value(value).map_err(|error| format!("the snippet file has the wrong shape: {error}"))?;
        if file.version != EXPORT_VERSION {
            return Err(format!("snippet file version {} is not supported", file.version));
        }
        return Ok(file.snippets);
    }
    let editor: std::collections::BTreeMap<String, EditorSnippet> = serde_json::from_value(value)
        .map_err(|error| format!("the file is neither a BookiE snippet export nor an editor snippet file: {error}"))?;
    Ok(editor
        .into_iter()
        .map(|(name, snippet)| Snippet {
            name,
            body: match snippet.body {
                EditorBody::Text(text) => text,
                EditorBody::Lines(lines) => lines.join("\n"),
            },
        })
        .collect())
}

pub fn expand(body: &str) -> Result<Expansion, String> {
    let segments = snippet_segments(body)?;
    let mut defaults = HashMap::new();
    for segment in &segments {
        if let SnippetSegment::TabStop(index, Some(value)) = segment {
            defaults.entry(*index).or_insert_with(|| value.clone());
        }
    }

    let mut text = String::with_capacity(body.len());
    let mut ranges: HashMap<usize, Vec<Range<usize>>> = HashMap::new();
    for segment in segments {
        match segment {
            SnippetSegment::Text(value) => text.push_str(&value),
            SnippetSegment::TabStop(index, _) => {
                let start = text.len();
                if let Some(value) = defaults.get(&index) {
                    text.push_str(value);
                }
                ranges.entry(index).or_default().push(start..text.len());
            }
        }
    }

    let cursor = ranges
        .get(&0)
        .and_then(|positions| positions.first())
        .map_or(text.len(), |position| position.start);
    ranges
        .entry(0)
        .or_insert_with(|| std::iter::once(cursor..cursor).collect());
    let mut tab_stops = ranges
        .into_iter()
        .map(|(index, ranges)| TabStop { index, ranges })
        .collect::<Vec<_>>();
    tab_stops.sort_by_key(|stop| (stop.index == 0, stop.index));
    Ok(Expansion {
        text,
        cursor,
        tab_stops,
    })
}

enum SnippetSegment {
    Text(String),
    TabStop(usize, Option<String>),
}

fn snippet_segments(body: &str) -> Result<Vec<SnippetSegment>, String> {
    let bytes = body.as_bytes();
    let mut segments = Vec::new();
    let mut index = 0;
    let mut text_start = 0;
    while index < bytes.len() {
        if bytes[index] != b'$' {
            index += body[index..].chars().next().map_or(1, char::len_utf8);
            continue;
        }
        if bytes.get(index + 1) == Some(&b'$') {
            push_text(&mut segments, &body[text_start..index]);
            segments.push(SnippetSegment::Text("$".into()));
            index += 2;
            text_start = index;
            continue;
        }
        if bytes.get(index + 1).is_some_and(u8::is_ascii_digit) {
            push_text(&mut segments, &body[text_start..index]);
            let end = digit_end(bytes, index + 1);
            segments.push(SnippetSegment::TabStop(parse_index(body, index + 1..end)?, None));
            index = end;
            text_start = index;
            continue;
        }
        if bytes.get(index + 1) == Some(&b'{') && bytes.get(index + 2).is_some_and(u8::is_ascii_digit) {
            push_text(&mut segments, &body[text_start..index]);
            let stop_start = index;
            let digit_start = index + 2;
            let digits_end = digit_end(bytes, digit_start);
            let stop_index = parse_index(body, digit_start..digits_end)?;
            match bytes.get(digits_end) {
                Some(b'}') => {
                    segments.push(SnippetSegment::TabStop(stop_index, None));
                    index = digits_end + 1;
                }
                Some(b':') => {
                    let default_start = digits_end + 1;
                    let close = placeholder_end(body, default_start, stop_start)?;
                    segments.push(SnippetSegment::TabStop(
                        stop_index,
                        Some(unescape_dollars(&body[default_start..close])),
                    ));
                    index = close + 1;
                }
                _ => return Err(format!("invalid placeholder at byte {stop_start}")),
            }
            text_start = index;
            continue;
        }
        index += 1;
    }
    push_text(&mut segments, &body[text_start..]);
    Ok(segments)
}

fn push_text(segments: &mut Vec<SnippetSegment>, text: &str) {
    if !text.is_empty() {
        segments.push(SnippetSegment::Text(text.into()));
    }
}

fn digit_end(bytes: &[u8], start: usize) -> usize {
    let mut end = start;
    while bytes.get(end).is_some_and(u8::is_ascii_digit) {
        end += 1;
    }
    end
}

fn parse_index(body: &str, range: Range<usize>) -> Result<usize, String> {
    let start = range.start;
    body[range]
        .parse()
        .map_err(|_| format!("placeholder index is too large at byte {start}"))
}

fn placeholder_end(body: &str, mut index: usize, stop_start: usize) -> Result<usize, String> {
    let bytes = body.as_bytes();
    while index < bytes.len() {
        if bytes[index] == b'}' {
            return Ok(index);
        }
        if bytes[index] == b'$' {
            match bytes.get(index + 1) {
                Some(b'$') => {
                    index += 2;
                    continue;
                }
                Some(b'{') if bytes.get(index + 2).is_some_and(u8::is_ascii_digit) => {
                    return Err(format!("nested placeholder at byte {index}"));
                }
                Some(next) if next.is_ascii_digit() => {
                    return Err(format!("nested placeholder at byte {index}"));
                }
                _ => {}
            }
        }
        index += body[index..].chars().next().map_or(1, char::len_utf8);
    }
    Err(format!("unclosed placeholder at byte {stop_start}"))
}

fn unescape_dollars(text: &str) -> String {
    text.replace("$$", "$")
}

fn valid_name(name: &str) -> Option<String> {
    let name = name.trim();
    (!name.is_empty() && name.chars().count() <= MAX_NAME_CHARS && !name.chars().any(char::is_control))
        .then(|| name.to_string())
}

fn is_valid(key: &str, snippet: &Snippet) -> bool {
    valid_name(&snippet.name).is_some_and(|name| name.to_lowercase() == key)
        && !snippet.body.trim().is_empty()
        && snippet.body.len() <= MAX_BODY_BYTES
        && expand(&snippet.body).is_ok()
}

#[cfg(test)]
#[path = "snippets_tests.rs"]
mod tests;
