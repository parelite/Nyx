use thiserror::Error;

pub type Result<T, E = DbError> = std::result::Result<T, E>;

#[derive(Debug, Error)]
pub enum DbError {
    /// The URL was malformed or the server could not be reached.
    #[error("could not connect: {0}")]
    Connect(String),
    /// A model definition cannot be stored on this backend.
    #[error("schema error: {0}")]
    Schema(String),
    /// A `where`, `data` or `order_by` argument does not fit the model.
    #[error("invalid query: {0}")]
    Query(String),
    #[error("no {model} record matched the query")]
    NotFound { model: String },
    #[error("a {model} record with the same {} already exists", fields.join(", "))]
    UniqueViolation { model: String, fields: Vec<String> },
    #[error("{0} is not supported by this backend")]
    Unsupported(String),
    /// Another write changed the same data first; the transaction can be retried.
    #[error("transaction conflict: {0}")]
    Conflict(String),
    #[error("the transaction was already committed or rolled back")]
    TransactionClosed,
    #[error("database error: {0}")]
    Backend(String),
}

#[expect(clippy::needless_pass_by_value, reason = "taken by value so these fit `map_err`")]
impl DbError {
    pub(crate) fn connect(message: impl ToString) -> Self {
        Self::Connect(message.to_string())
    }

    pub(crate) fn schema(message: impl ToString) -> Self {
        Self::Schema(message.to_string())
    }

    pub(crate) fn query(message: impl ToString) -> Self {
        Self::Query(message.to_string())
    }

    pub(crate) fn backend(message: impl ToString) -> Self {
        Self::Backend(message.to_string())
    }
}

impl From<sqlx::Error> for DbError {
    fn from(error: sqlx::Error) -> Self {
        match error {
            sqlx::Error::PoolTimedOut | sqlx::Error::PoolClosed | sqlx::Error::Io(_) | sqlx::Error::Tls(_) => {
                Self::connect(error)
            }
            other => Self::backend(other),
        }
    }
}
