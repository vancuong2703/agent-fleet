//! Validated model market prices, local overrides and atomic persistence.
#![allow(dead_code)] // Public P4 entry points are connected in Wave 2.

use crate::core::{CorePaths, FleetError, random_hex};
use crate::protocol::{CreditPrice, ModelPrice, ModelPrices, RankWeights};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
};

pub fn empty_prices() -> ModelPrices {
    ModelPrices {
        currency: "USD".into(),
        models: Default::default(),
        credits: Default::default(),
        rank_weights: RankWeights::default(),
    }
}

pub fn default_prices() -> ModelPrices {
    let value = serde_json::from_str(include_str!("../../../../../shared/model-prices.json"))
        .expect("shipped model prices must be valid JSON");
    validate_model_prices(&value).expect("shipped model prices must validate")
}

pub fn load_prices(paths: &CorePaths) -> Result<ModelPrices, FleetError> {
    let raw = match fs::read_to_string(paths.model_prices()) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(default_prices()),
        Err(e) => return Err(FleetError::internal(e.to_string())),
    };
    let value = serde_json::from_str(&raw)
        .map_err(|e| FleetError::internal(format!("model-prices.json is not valid JSON: {e}")))?;
    validate_model_prices(&value).map_err(|e| FleetError::internal(e.message))
}

fn rate(value: Option<&Value>) -> bool {
    value.is_some_and(|v| v.is_null() || v.as_f64().is_some_and(|n| n.is_finite() && n >= 0.0))
}
fn optional_string(value: Option<&Value>) -> bool {
    value.is_none_or(Value::is_string)
}
fn optional_nullable_string(value: Option<&Value>) -> bool {
    value.is_none_or(|v| v.is_null() || v.is_string())
}
fn bad(message: impl Into<String>) -> FleetError {
    FleetError::bad_request(message)
}

pub fn validate_model_prices(value: &Value) -> Result<ModelPrices, FleetError> {
    let root = value
        .as_object()
        .ok_or_else(|| bad("model prices must be an object"))?;
    if root.get("currency").and_then(Value::as_str) != Some("USD") {
        return Err(bad("model prices: currency must be USD"));
    }
    let raw_models = root
        .get("models")
        .and_then(Value::as_object)
        .ok_or_else(|| bad("model prices: models must be an object"))?;
    let mut models = BTreeMap::<String, ModelPrice>::new();
    for (name, value) in raw_models {
        let price = value
            .as_object()
            .ok_or_else(|| bad(format!("price for {name} must be an object")))?;
        for key in ["input", "cachedInput", "output"] {
            if !rate(price.get(key)) {
                return Err(bad(format!(
                    "price for {name}: {key} must be a non-negative number or null"
                )));
            }
        }
        if price
            .get("billing")
            .is_some_and(|v| !matches!(v.as_str(), Some("api" | "free" | "included")))
        {
            return Err(bad(format!(
                "price for {name}: billing must be api, free or included"
            )));
        }
        if !optional_string(price.get("equivalentOf")) {
            return Err(bad(format!(
                "price for {name}: equivalentOf must be a string"
            )));
        }
        if price.get("aliases").is_some_and(|v| {
            v.as_array()
                .is_none_or(|a| a.iter().any(|v| !v.is_string()))
        }) {
            return Err(bad(format!(
                "price for {name}: aliases must be an array of strings"
            )));
        }
        if !optional_string(price.get("source")) || !optional_string(price.get("note")) {
            return Err(bad(format!(
                "price for {name}: source/note must be strings"
            )));
        }
        if !optional_nullable_string(price.get("updatedAt")) {
            return Err(bad(format!(
                "price for {name}: updatedAt must be a string or null"
            )));
        }
        if price.get("userScore").is_some_and(|v| {
            !v.is_null()
                && v.as_f64()
                    .is_none_or(|n| !n.is_finite() || !(0.0..=100.0).contains(&n))
        }) {
            return Err(bad(format!(
                "price for {name}: userScore must be between 0 and 100 or null"
            )));
        }
        let mut parsed: ModelPrice =
            serde_json::from_value(value.clone()).map_err(|e| bad(e.to_string()))?;
        // Nested Option otherwise collapses explicit null and an absent field.
        parsed.user_score = price.get("userScore").map(Value::as_f64);
        parsed.updated_at = price
            .get("updatedAt")
            .map(|v| v.as_str().map(str::to_owned));
        models.insert(name.clone(), parsed);
    }
    let mut owners: BTreeMap<String, String> =
        models.keys().map(|n| (n.clone(), n.clone())).collect();
    for (name, price) in &models {
        for alias in price.aliases.iter().flatten() {
            if alias.trim().is_empty() || owners.get(alias).is_some_and(|owner| owner != name) {
                return Err(bad(format!("Ambiguous model alias: {alias}")));
            }
            owners.insert(alias.clone(), name.clone());
        }
        let mut seen = BTreeSet::from([name.as_str()]);
        let mut equivalent = price.equivalent_of.as_deref();
        while let Some(key) = equivalent {
            let next = models
                .get(key)
                .ok_or_else(|| bad(format!("Unknown equivalent model: {key}")))?;
            if !seen.insert(key) {
                return Err(bad(format!("Cyclic equivalent model: {name}")));
            }
            equivalent = next.equivalent_of.as_deref();
        }
    }
    let raw_credits = root
        .get("credits")
        .and_then(Value::as_object)
        .ok_or_else(|| bad("model prices: credits must be an object"))?;
    let mut credits = BTreeMap::new();
    for (agent, value) in raw_credits {
        if !["codex", "qodercli", "agy", "opencode", "dsh", "fake"].contains(&agent.as_str()) {
            return Err(bad(format!("model prices: unknown agent {agent}")));
        }
        let credit = value.as_object().filter(|c| rate(c.get("usdPerCredit"))).ok_or_else(|| bad(format!("model prices: credits.{agent}.usdPerCredit must be a non-negative number or null")))?;
        if !optional_string(credit.get("source")) || !optional_string(credit.get("note")) {
            return Err(bad(format!(
                "model prices: credits.{agent} source/note must be strings"
            )));
        }
        if !optional_nullable_string(credit.get("updatedAt")) {
            return Err(bad(format!(
                "model prices: credits.{agent}.updatedAt must be a string or null"
            )));
        }
        let mut parsed: CreditPrice =
            serde_json::from_value(value.clone()).map_err(|e| bad(e.to_string()))?;
        parsed.updated_at = credit
            .get("updatedAt")
            .map(|v| v.as_str().map(str::to_owned));
        credits.insert(agent.clone(), parsed);
    }
    let rank_weights = match root.get("rankWeights") {
        None => RankWeights::default(),
        Some(value) => {
            let weights = value
                .as_object()
                .ok_or_else(|| bad("rankWeights must be an object"))?;
            for key in ["review", "success", "speed", "cost"] {
                if weights
                    .get(key)
                    .and_then(Value::as_f64)
                    .is_none_or(|n| !n.is_finite() || n < 0.0)
                {
                    return Err(bad(format!(
                        "rankWeights.{key} must be a non-negative number"
                    )));
                }
            }
            if ["review", "success", "speed", "cost"]
                .iter()
                .all(|k| weights[*k].as_f64() == Some(0.0))
            {
                return Err(bad("rankWeights must include a positive weight"));
            }
            serde_json::from_value(value.clone()).map_err(|e| bad(e.to_string()))?
        }
    };
    Ok(ModelPrices {
        currency: "USD".into(),
        models,
        credits,
        rank_weights,
    })
}

pub fn save_prices(paths: &CorePaths, value: &Value) -> Result<ModelPrices, FleetError> {
    let validated = validate_model_prices(value)?;
    let file = paths.model_prices();
    let tmp = file.with_extension(format!(
        "json.{}.tmp",
        random_hex(16).map_err(FleetError::from)?
    ));
    let result = (|| -> std::io::Result<()> {
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        output.write_all(serde_json::to_string_pretty(&validated)?.as_bytes())?;
        output.write_all(b"\n")?;
        output.sync_all()?;
        drop(output);
        fs::rename(&tmp, &file)
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(tmp);
        return Err(FleetError::internal(e.to_string()));
    }
    Ok(validated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn value() -> Value {
        json!({"currency":"USD","models":{"a":{"input":1,"cachedInput":0,"output":null}},"credits":{}})
    }
    #[test]
    fn shipped_prices_and_null_zero_roundtrip() {
        let shipped = default_prices();
        assert!(!shipped.models.is_empty());
        assert_eq!(
            shipped,
            validate_model_prices(&serde_json::to_value(&shipped).unwrap()).unwrap()
        );
        let mut v = value();
        v["models"]["a"]["userScore"] = Value::Null;
        v["models"]["a"]["updatedAt"] = Value::Null;
        let p = validate_model_prices(&v).unwrap();
        assert_eq!(p.models["a"].cached_input, Some(0.0));
        assert_eq!(p.models["a"].output, None);
        let saved = serde_json::to_value(p).unwrap();
        assert_eq!(saved["models"]["a"].get("userScore"), Some(&Value::Null));
        assert_eq!(saved["models"]["a"].get("updatedAt"), Some(&Value::Null));
    }
    #[test]
    fn rejects_invalid_prices_with_node_messages() {
        for (key, replacement, expected) in [
            (
                "input",
                json!(-1),
                "price for a: input must be a non-negative number or null",
            ),
            ("equivalentOf", json!("a"), "Cyclic equivalent model: a"),
            (
                "equivalentOf",
                json!("missing"),
                "Unknown equivalent model: missing",
            ),
            ("aliases", json!([" "]), "Ambiguous model alias:  "),
            (
                "userScore",
                json!(101),
                "price for a: userScore must be between 0 and 100 or null",
            ),
        ] {
            let mut v = value();
            v["models"]["a"][key] = replacement;
            assert_eq!(validate_model_prices(&v).unwrap_err().message, expected);
        }
        let mut v = value();
        v["currency"] = json!("EUR");
        assert_eq!(
            validate_model_prices(&v).unwrap_err().message,
            "model prices: currency must be USD"
        );
        v = value();
        v["rankWeights"] = json!({"review":0,"success":0,"speed":0,"cost":0});
        assert_eq!(
            validate_model_prices(&v).unwrap_err().message,
            "rankWeights must include a positive weight"
        );
        v = value();
        v["models"]["b"] = v["models"]["a"].clone();
        v["models"]["a"]["aliases"] = json!(["x"]);
        v["models"]["b"]["aliases"] = json!(["x"]);
        assert_eq!(
            validate_model_prices(&v).unwrap_err().message,
            "Ambiguous model alias: x"
        );
        v["models"]["a"].as_object_mut().unwrap().remove("aliases");
        v["models"]["a"]["equivalentOf"] = json!("b");
        v["models"]["b"]["equivalentOf"] = json!("a");
        assert_eq!(
            validate_model_prices(&v).unwrap_err().message,
            "Cyclic equivalent model: a"
        );
    }
    #[test]
    fn atomic_save_load_and_corrupt_file_is_preserved() {
        let root = std::env::temp_dir().join(format!("fleet-prices-{}", random_hex(8).unwrap()));
        let paths = CorePaths::from_dir(root.clone()).unwrap();
        assert_eq!(load_prices(&paths).unwrap(), default_prices());
        assert!(!paths.model_prices().exists());
        let first = save_prices(&paths, &value()).unwrap();
        assert_eq!(load_prices(&paths).unwrap(), first);
        let mut v = value();
        v["models"]["a"]["input"] = json!(2);
        let second = save_prices(&paths, &v).unwrap();
        assert_eq!(load_prices(&paths).unwrap(), second);
        v["models"]["a"]["input"] = json!(-1);
        assert!(save_prices(&paths, &v).is_err());
        assert_eq!(load_prices(&paths).unwrap(), second);
        fs::write(paths.model_prices(), "{broken").unwrap();
        assert!(
            load_prices(&paths)
                .unwrap_err()
                .message
                .starts_with("model-prices.json is not valid JSON:")
        );
        assert_eq!(fs::read_to_string(paths.model_prices()).unwrap(), "{broken");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        fs::remove_dir_all(root).unwrap();
    }
}
