use nyx_engine::{Database, Schema};
use pyo3::prelude::*;
use pyo3::types::PyBytes;
use pyo3_async_runtimes::tokio::future_into_py;

use crate::errors::to_python;

fn to_bytes(response: &[u8]) -> Py<PyBytes> {
    Python::attach(|py| PyBytes::new(py, response).unbind())
}

#[derive(Debug)]
#[pyclass(frozen, module = "nyx._native")]
pub struct Engine {
    database: Database,
}

#[pymethods]
impl Engine {
    #[staticmethod]
    fn connect<'py>(py: Python<'py>, url: String, schema: &[u8]) -> PyResult<Bound<'py, PyAny>> {
        let schema = Schema::from_json(schema).map_err(to_python)?;

        future_into_py(py, async move {
            let database = Database::connect(&url, schema).await.map_err(to_python)?;

            Ok(Engine { database })
        })
    }

    #[getter]
    fn backend(&self) -> &'static str {
        self.database.backend()
    }

    fn run<'py>(&self, py: Python<'py>, request: Vec<u8>) -> PyResult<Bound<'py, PyAny>> {
        let database = self.database.clone();

        future_into_py(py, async move {
            let response = database.run(&request).await.map_err(to_python)?;

            Ok(to_bytes(&response))
        })
    }

    fn push<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let database = self.database.clone();

        future_into_py(py, async move { database.push().await.map_err(to_python) })
    }

    fn begin<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let database = self.database.clone();

        future_into_py(py, async move {
            let session = database.begin().await.map_err(to_python)?;

            Ok(Session { session })
        })
    }

    fn close<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let database = self.database.clone();

        future_into_py(py, async move { database.close().await.map_err(to_python) })
    }
}

#[derive(Debug)]
#[pyclass(frozen, module = "nyx._native")]
pub struct Session {
    session: nyx_engine::Session,
}

#[pymethods]
impl Session {
    fn run<'py>(&self, py: Python<'py>, request: Vec<u8>) -> PyResult<Bound<'py, PyAny>> {
        let session = self.session.clone();

        future_into_py(py, async move {
            let response = session.run(&request).await.map_err(to_python)?;

            Ok(to_bytes(&response))
        })
    }

    fn commit<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let session = self.session.clone();

        future_into_py(py, async move { session.commit().await.map_err(to_python) })
    }

    fn rollback<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let session = self.session.clone();

        future_into_py(py, async move { session.rollback().await.map_err(to_python) })
    }
}
