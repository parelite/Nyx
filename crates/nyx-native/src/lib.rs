mod database;
mod errors;

use pyo3::prelude::*;

#[pymodule]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<database::Engine>()?;
    module.add_class::<database::Session>()?;
    module.add("EngineError", module.py().get_type::<errors::EngineError>())?;

    Ok(())
}
