use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteCapability {
    Unknown,
    Denied,
    Granted,
    ColumnLimited { columns: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectWriteCapabilities {
    pub insert: WriteCapability,
    pub update: WriteCapability,
    pub delete: WriteCapability,
}

impl ObjectWriteCapabilities {
    pub const fn unknown() -> Self {
        Self {
            insert: WriteCapability::Unknown,
            update: WriteCapability::Unknown,
            delete: WriteCapability::Unknown,
        }
    }
}

impl Default for ObjectWriteCapabilities {
    fn default() -> Self {
        Self::unknown()
    }
}
