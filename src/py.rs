//! Python binding: the storage shell (Python) drives the pure engine (Rust) via JSON.
//! prepare -> (shell reserves in TigerBeetle, commits to PostgreSQL) -> apply_prepared.

use crate::engine::{post, Posting};
use crate::model::{Document, Request};
use crate::sim::{random_request, Rng};
use crate::state::State;
use crate::{check, sample, Config};
use pyo3::exceptions::{PyException, PyValueError};
use pyo3::prelude::*;

pyo3::create_exception!(ledger_kernel, Rejected, PyException);

fn bad<E: std::fmt::Display>(e: E) -> PyErr {
    PyValueError::new_err(e.to_string())
}

#[pyclass]
struct Engine {
    config: Config,
    state: State,
    prepared: Option<Posting>,
    rng: Rng,
}

#[pymethods]
impl Engine {
    #[new]
    #[pyo3(signature = (config_json, seed = 1))]
    fn new(config_json: &str, seed: u64) -> PyResult<Self> {
        Ok(Self { config: serde_json::from_str(config_json).map_err(bad)?, state: State::default(), prepared: None, rng: Rng::new(seed) })
    }

    /// Compute the document for a request without changing state. Raises Rejected.
    fn prepare(&mut self, request_json: &str) -> PyResult<String> {
        if self.prepared.is_some() {
            return Err(bad("a posting is already prepared"));
        }
        let req: Request = serde_json::from_str(request_json).map_err(bad)?;
        let p = post(&self.config, &self.state, &req).map_err(|e| Rejected::new_err(e.to_string()))?;
        let out = serde_json::to_string(&p.document).map_err(bad)?;
        self.prepared = Some(p);
        Ok(out)
    }

    /// Call only after the document is safely stored.
    fn apply_prepared(&mut self) -> PyResult<()> {
        let p = self.prepared.take().ok_or_else(|| bad("nothing prepared"))?;
        self.state.apply(p).map_err(|e| Rejected::new_err(e.to_string()))
    }

    /// Warnings and information messages from the company rules for the prepared posting.
    fn prepared_messages(&self) -> PyResult<String> {
        let p = self.prepared.as_ref().ok_or_else(|| bad("nothing prepared"))?;
        serde_json::to_string(&p.messages).map_err(bad)
    }

    fn discard_prepared(&mut self) {
        self.prepared = None;
    }

    /// Rebuild state from stored documents, in posting order.
    fn replay(&mut self, document_json: &str) -> PyResult<()> {
        if self.prepared.is_some() {
            return Err(bad("cannot replay while a posting is prepared"));
        }
        let d: Document = serde_json::from_str(document_json).map_err(bad)?;
        self.state.apply_document_for(&self.config, d).map_err(|e| Rejected::new_err(e.to_string()))
    }

    fn audit(&self) -> PyResult<()> {
        check::audit(&self.config, &self.state).map_err(bad)
    }

    /// Number of documents in the main ledger.
    fn document_count(&self) -> usize {
        self.state.order.len()
    }

    /// Number of documents including those posted only to a parallel ledger.
    fn total_document_count(&self) -> usize {
        self.state.documents.len() + self.state.dims.ledger_docs.len()
    }

    /// A random request (mix of good and bad) for load tests.
    fn random_request(&mut self) -> PyResult<String> {
        let r = random_request(&mut self.rng, &self.state);
        serde_json::to_string(&r).map_err(bad)
    }
}

/// The document as the engine would serialize it (for diagnosing storage round trips).
#[pyfunction]
fn canonical_document(document_json: &str) -> PyResult<String> {
    let d: Document = serde_json::from_str(document_json).map_err(bad)?;
    serde_json::to_string(&d).map_err(bad)
}

#[pyfunction]
fn sample_config() -> PyResult<String> {
    serde_json::to_string(&sample::config()).map_err(bad)
}

#[pymodule]
fn ledger_kernel(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<Engine>()?;
    m.add_function(wrap_pyfunction!(sample_config, m)?)?;
    m.add_function(wrap_pyfunction!(canonical_document, m)?)?;
    m.add("Rejected", m.py().get_type::<Rejected>())?;
    Ok(())
}
