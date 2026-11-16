//! Model market prices loader, validator, and atomic saver (Wave 0 stub — Worker 1D implements).
#![allow(dead_code)]

use serde_json::Value;

use crate::core::{CorePaths, FleetError};
use crate::protocol::{ModelPrices, RankWeights};

pub fn empty_prices() -> ModelPrices {
    ModelPrices {
        currency: "USD".to_string(),
        models: Default::default(),
        credits: Default::default(),
        rank_weights: RankWeights::default(),
    }
}

pub fn load_prices(_paths: &CorePaths) -> Result<ModelPrices, FleetError> {
    Ok(empty_prices())
}

pub fn save_prices(_paths: &CorePaths, _value: &Value) -> Result<ModelPrices, FleetError> {
    Ok(empty_prices())
}
