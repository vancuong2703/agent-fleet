//! Usage recorder, model catalog/prefs, model list, reasoning probes, and calibration (Wave 0 stub — Worker 1C implements).
#![allow(dead_code)]

use crate::core::FleetError;
use crate::protocol::{CalibratedRate, ModelRates};

#[derive(Clone, Debug, Default)]
pub struct ModelPrefs {
    pub pinned: Vec<String>,
    pub hidden: Vec<String>,
    pub rates: std::collections::BTreeMap<String, ModelRates>,
}

#[derive(Clone, Debug)]
pub struct DiscoveredModel {
    pub id: String,
    pub label: String,
    pub reasoning_levels: Option<Vec<String>>,
    pub reasoning_default: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct DiscoveredModelList {
    pub ids: Vec<DiscoveredModel>,
    pub verified: bool,
    pub fetched_at: Option<u64>,
}

pub fn codex_default_model() -> Option<String> {
    None
}

pub fn update_model_pref_stub(
    _data_dir: &std::path::Path,
    _agent: &str,
    _model: &str,
) -> Result<ModelPrefs, FleetError> {
    Ok(ModelPrefs::default())
}

pub fn empty_calibrated(_agent: &str) -> Vec<CalibratedRate> {
    Vec::new()
}
