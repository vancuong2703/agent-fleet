//! Model evaluation, ranking, and calendar-day usage report computation (Wave 0 stub — Worker 1D implements).
#![allow(dead_code)]

use crate::core::store::Store;
use crate::core::FleetError;
use crate::protocol::{EvalDetail, EvalResponse, ModelPrices, UsageReport};

pub fn compute_eval_stub(
    _store: &Store,
    _prices: &ModelPrices,
    _days: u64,
    _category: Option<&str>,
    _all: bool,
    _now_ms: u64,
) -> Result<EvalResponse, FleetError> {
    Err(FleetError::internal("eval not implemented yet"))
}

pub fn compute_eval_detail_stub(
    _store: &Store,
    _prices: &ModelPrices,
    _agent: Option<&str>,
    _provider: Option<&str>,
    _model: &str,
    _days: u64,
    _category: Option<&str>,
    _now_ms: u64,
) -> Result<Option<EvalDetail>, FleetError> {
    Ok(None)
}

pub fn compute_usage_report_stub(
    _store: &Store,
    _prices: &ModelPrices,
    _days: u64,
    _now_ms: u64,
) -> Result<UsageReport, FleetError> {
    Err(FleetError::internal("usage_report not implemented yet"))
}
