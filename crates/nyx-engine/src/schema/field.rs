use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Int,
    Float,
    Bool,
    Text,
    Bytes,
    Json,
    Timestamp,
    Uuid,
}

impl Kind {
    /// The Python type, for error messages.
    pub fn name(self) -> &'static str {
        match self {
            Self::Int => "int",
            Self::Float => "float",
            Self::Bool => "bool",
            Self::Text => "str",
            Self::Bytes => "bytes",
            Self::Json => "json",
            Self::Timestamp => "datetime",
            Self::Uuid => "UUID",
        }
    }

    pub fn is_numeric(self) -> bool {
        matches!(self, Self::Int | Self::Float)
    }

    pub fn is_ordered(self) -> bool {
        !matches!(self, Self::Bytes | Self::Json)
    }

    pub fn can_be_key(self) -> bool {
        !matches!(self, Self::Float | Self::Json)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Field {
    /// The attribute name on the Python class, used in `where`, `data` and `order_by`.
    pub name: String,
    /// The stored column name, and the key in encoded records (msgspec's `encode_name`).
    pub column: String,
    pub kind: Kind,
    #[serde(default)]
    pub nullable: bool,
    /// Assigned by the database when a record is created with `0` or `None`.
    #[serde(default)]
    pub auto: bool,
    /// The Python default, used to fill the column on rows written before the field existed.
    #[serde(default)]
    pub default: Option<serde_json::Value>,
}
