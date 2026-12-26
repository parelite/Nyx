use serde::Deserialize;
use serde_json::Value as Json;

#[derive(Debug, Deserialize)]
pub struct Request {
    pub model: String,
    #[serde(flatten)]
    pub operation: Operation,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Operation {
    FindUnique {
        #[serde(rename = "where")]
        filter: Json,
        #[serde(default)]
        include: Option<Json>,
    },
    FindFirst(Selection),
    FindMany(Selection),
    Count {
        #[serde(rename = "where", default)]
        filter: Option<Json>,
    },
    Create {
        data: Json,
    },
    CreateMany {
        data: Vec<Json>,
        #[serde(default)]
        skip_duplicates: bool,
    },
    Update {
        #[serde(rename = "where")]
        filter: Json,
        data: Json,
    },
    UpdateMany {
        #[serde(rename = "where", default)]
        filter: Option<Json>,
        data: Json,
    },
    Upsert {
        #[serde(rename = "where")]
        filter: Json,
        create: Json,
        update: Json,
    },
    Delete {
        #[serde(rename = "where")]
        filter: Json,
    },
    DeleteMany {
        #[serde(rename = "where", default)]
        filter: Option<Json>,
    },
}

#[derive(Debug, Deserialize)]
pub struct Selection {
    #[serde(rename = "where", default)]
    pub filter: Option<Json>,
    #[serde(default)]
    pub order_by: Option<Json>,
    #[serde(default)]
    pub skip: u64,
    #[serde(default)]
    pub take: Option<u64>,
    #[serde(default)]
    pub include: Option<Json>,
}
