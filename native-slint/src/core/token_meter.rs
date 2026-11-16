//! Token metering for Qoder stream-json output (Wave 0 contract stub — Worker 1C implements).
#![allow(dead_code)]

use serde_json::Value;

pub fn count_tokens(_text: &str) -> Option<u64> {
    Some(0)
}

pub fn create_qoder_meter(_brief: &str) -> Box<dyn FnMut(&str) -> Vec<Value> + Send> {
    Box::new(|_| Vec::new())
}
