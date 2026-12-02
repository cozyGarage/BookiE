use std::collections::HashMap;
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
}

#[derive(Clone)]
pub struct SnippetStore {
    file: Arc<StateFile<HashMap<String, Snippet>>>,
}

impl SnippetStore {
    pub fn open() -> Option<Self> {
        Some(Self::open_at(xdg_config_path(FILE)?))
    }

    fn open_at(path: std::path::PathBuf) -> Self {
        let stores = OPEN_STORES.get_or_init(|| Mutex::new(HashMap::new()));
        let mut stores = stores.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(file) = stores.get(&path).and_then(Weak::upgrade) {
            return Self { file };
        }
        let file = Arc::new(StateFile::load(path.clone()));
        stores.insert(path, Arc::downgrade(&file));
        Self { file }
    }

    pub fn load_at(path: std::path::PathBuf) -> Self {
        Self {
            file: Arc::new(StateFile::load(path)),
        }
    }

    pub fn flush(&self) -> Result<(), String> {
        self.file.flush()
    }

    pub fn list(&self) -> Vec<Snippet> {
        let mut snippets = self
            .file
            .read(|map| {
                map.iter()
                    .filter(|(key, snippet)| is_valid(key, snippet))
                    .map(|(_, snippet)| snippet.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        snippets.sort_by_key(|snippet| snippet.name.to_lowercase());
        snippets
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
        let key = name.to_lowercase();
        let exists = self.file.read(|map| map.contains_key(&key)).unwrap_or(false);
        let count = self.file.read(HashMap::len).unwrap_or(0);
        if !exists && count >= MAX_SNIPPETS {
            return Err("There is already the maximum number of snippets.".into());
        }
        let snippet = Snippet {
            name,
            body: body.to_string(),
        };
        self.file.update(|map| {
            map.insert(key, snippet);
        })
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
    pub fn export_json(&self) -> String {
        let file = SnippetFile {
            version: EXPORT_VERSION,
            snippets: self.list(),
        };
        serde_json::to_string_pretty(&file).unwrap_or_default()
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
            if keys.contains(&key) {
                return Err(format!("the name {} appears twice", snippet.name.trim()));
            }
            keys.push(key);
        }
        let existing = self
            .file
            .read(|map| map.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        let total = existing.len() + keys.iter().filter(|key| !existing.contains(key)).count();
        if total > MAX_SNIPPETS {
            return Err(format!(
                "the import would make {total} snippets; the limit is {MAX_SNIPPETS}"
            ));
        }
        let count = incoming.len();
        self.file.update(|map| {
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
        })?;
        Ok(count)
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

pub fn expand(body: &str) -> Expansion {
    let mut text = String::with_capacity(body.len());
    let mut cursor = None;
    let mut chars = body.chars().peekable();
    while let Some(character) = chars.next() {
        if character != '$' {
            text.push(character);
            continue;
        }
        match chars.peek() {
            Some('$') => {
                chars.next();
                text.push('$');
            }
            Some('0') => {
                chars.next();
                cursor.get_or_insert(text.len());
            }
            _ => text.push('$'),
        }
    }
    let cursor = cursor.unwrap_or(text.len());
    Expansion { text, cursor }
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
}

#[cfg(test)]
#[path = "snippets_tests.rs"]
mod tests;
