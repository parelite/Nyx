use nyx_engine::DbError;
use pyo3::exceptions::PyException;
use pyo3::prelude::*;

pyo3::create_exception!(_native, EngineError, PyException);

/// Raised as `EngineError(kind, message, model, fields)`; `nyx.errors` turns `kind` into the
/// matching exception class.
pub fn to_python(error: DbError) -> PyErr {
    let message = error.to_string();

    let (kind, model, fields) = match error {
        DbError::Connect(_) => ("unavailable", None, Vec::new()),
        DbError::Schema(_) => ("schema", None, Vec::new()),
        DbError::Query(_) => ("query", None, Vec::new()),
        DbError::NotFound { model } => ("not_found", Some(model), Vec::new()),
        DbError::UniqueViolation { model, fields } => ("unique", Some(model), fields),
        DbError::Unsupported(_) => ("unsupported", None, Vec::new()),
        DbError::Conflict(_) => ("conflict", None, Vec::new()),
        DbError::TransactionClosed => ("closed", None, Vec::new()),
        DbError::Backend(_) => ("backend", None, Vec::new()),
    };

    EngineError::new_err((kind, message, model, fields))
}
