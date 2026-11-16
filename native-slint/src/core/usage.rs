//! Usage attribution, local model preferences, read-only model discovery and calibration.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::core::{CorePaths, FleetError, local_day_from_ms, now_ms};
use crate::core::store::{ModelUsageDelta, Store};
use crate::protocol::{CalibratedRate, ModelRates, ReasoningOptions, RunModelUsage};

// The preview binary owns a root dsh_bridge module; the core library does not
// export it yet. Reuse the very same source without changing Wave 0 contracts.
#[path = "../dsh_bridge.rs"]
mod dsh_bridge;

const CACHE_MS: u64 = 24 * 60 * 60 * 1000;
const CALIBRATION_MS: u64 = 30 * CACHE_MS;
const TOKEN_FIELDS: [&str; 4] = ["inputTokens", "cachedInputTokens", "outputTokens", "reasoningTokens"];

#[derive(Clone, Debug)]
pub struct UsageContext {
    pub run_id: String,
    pub task_id: String,
    pub agent: String,
    pub selected_model: Option<String>,
}

#[derive(Default)]
struct TokenState {
    reported: [Option<u64>; 4],
    measured: [Option<u64>; 4],
    has_report: bool,
    has_measured: bool,
}

pub struct UsageRecorder<'a> {
    store: &'a Store,
    ctx: UsageContext,
    models: HashMap<String, TokenState>,
    seen: HashSet<String>,
    pending: Vec<(Value, u64)>,
    first_concrete: Option<String>,
    last_model: String,
    result_credits: Option<f64>,
    result_ts: u64,
    finalized: bool,
    observed: Vec<String>,
}

fn qoder_alias(model: &str) -> bool {
    let name = model.to_ascii_lowercase();
    name == "auto" || (name.starts_with('q') && name[1..].find("model").is_some_and(|index| {
        name[1..index + 1].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    }))
}

fn nonnegative(value: &Value) -> Option<f64> {
    value.as_f64().filter(|v| v.is_finite() && *v >= 0.0)
}

impl<'a> UsageRecorder<'a> {
    pub fn new(store: &'a Store, ctx: UsageContext) -> Self {
        Self { store, ctx, models: HashMap::new(), seen: HashSet::new(), pending: Vec::new(),
            first_concrete: None, last_model: "unknown".into(), result_credits: None,
            result_ts: 0, finalized: false, observed: Vec::new() }
    }

    pub fn observed_reported_models(&self) -> &[String] { &self.observed }

    fn preferred_model(&self) -> Option<&str> {
        self.ctx.selected_model.as_deref().or(self.first_concrete.as_deref())
    }

    fn note_observed(&mut self, model: &str) {
        let model = model.trim();
        if !model.is_empty() && !model.eq_ignore_ascii_case("auto") && !model.eq_ignore_ascii_case("unknown")
            && !self.observed.iter().any(|m| m == model) {
            self.observed.push(model.to_string());
        }
    }

    pub fn observe_model(&mut self, model: &str, on_row: &mut dyn FnMut(RunModelUsage)) -> Result<()> {
        self.last_model = model.to_string();
        if self.first_concrete.is_some() || qoder_alias(model) { return Ok(()); }
        self.first_concrete = Some(model.to_string());
        for (event, ts) in std::mem::take(&mut self.pending) { self.write_usage(&event, ts, on_row)?; }
        Ok(())
    }

    fn write_usage(&mut self, event: &Value, ts: u64, on_row: &mut dyn FnMut(RunModelUsage)) -> Result<()> {
        let original = event["model"].as_str().unwrap_or("unknown");
        let model = if self.ctx.agent == "qodercli" {
            self.ctx.selected_model.as_deref().unwrap_or_else(|| {
                if qoder_alias(original) { self.first_concrete.as_deref().unwrap_or(original) } else { original }
            })
        } else { original }.to_string();
        let source = event["tokenSource"].as_str().unwrap_or("reported");
        if let Some(id) = event["usageId"].as_str().filter(|s| !s.is_empty()) {
            if source != "measured" && !self.seen.insert(json!([model, event.get("provider"), id]).to_string()) { return Ok(()); }
        }
        let state = self.models.entry(model.clone()).or_default();
        let tokens = TOKEN_FIELDS.map(|field| event[field].as_u64());
        let has_tokens = tokens.iter().any(Option::is_some);
        let positive = tokens.iter().any(|value| value.is_some_and(|n| n > 0));
        let credits = nonnegative(&event["credits"]);
        if !has_tokens && credits.is_none() { return Ok(()); }
        if source == "reported" && positive { state.has_report = true; }
        if source == "measured" && has_tokens { state.has_measured = true; }
        if !(source == "measured" && state.has_report) {
            let target = if source == "measured" { &mut state.measured } else { &mut state.reported };
            for (slot, value) in target.iter_mut().zip(tokens) {
                if let Some(value) = value { *slot = Some(slot.unwrap_or(0).checked_add(value).context("usage token overflow")?); }
            }
        }
        let source = if state.has_report || !state.has_measured { "reported" } else { "measured" };
        let tokens = if source == "reported" { state.reported } else { state.measured };
        self.store.add_model_usage(ModelUsageDelta {
            run_id: self.ctx.run_id.clone(), task_id: self.ctx.task_id.clone(), agent: self.ctx.agent.clone(),
            model: model.clone(), provider: event["provider"].as_str().map(str::to_string), day: local_day_from_ms(ts),
            token_source: source.into(), credits, billable: event["billable"].as_bool(),
            credit_source: credits.map(|_| "reported".into()), ..Default::default()
        })?;
        on_row(self.store.replace_model_usage_tokens(&self.ctx.run_id, &model, tokens[0], tokens[1], tokens[2], tokens[3], source)?);
        Ok(())
    }

    pub fn record(&mut self, event: &Value, ts: u64, on_row: &mut dyn FnMut(RunModelUsage)) -> Result<()> {
        let kind = event["kind"].as_str();
        let model = event["model"].as_str();
        let reported_model = kind == Some("model") && event["source"] == "reported";
        if let Some(model) = model {
            if reported_model || kind == Some("usage") { self.note_observed(model); }
            if self.ctx.agent == "qodercli" && reported_model { self.observe_model(model, on_row)?; }
        }
        if kind != Some("usage") { return Ok(()); }
        if event["usageScope"] == "cumulative" {
            if self.ctx.agent == "qodercli" && event["usageId"] == "result" {
                if let Some(credits) = nonnegative(&event["credits"]) { self.result_credits = Some(credits); self.result_ts = ts; }
            }
            return Ok(());
        }
        if self.ctx.agent == "qodercli" {
            if let Some(model) = model {
                self.observe_model(model, on_row)?;
                if self.preferred_model().is_none() && qoder_alias(model) {
                    self.pending.push((event.clone(), ts));
                    return Ok(());
                }
            }
        }
        self.write_usage(event, ts, on_row)
    }

    fn rows(&self) -> Result<Vec<RunModelUsage>> {
        Ok(self.store.list_model_usage(Some(&self.ctx.task_id), None)?.into_iter().filter(|row| row.run_id == self.ctx.run_id).collect())
    }

    fn add_credits(&self, row: &RunModelUsage, credits: f64, source: &str, on_row: &mut dyn FnMut(RunModelUsage)) -> Result<()> {
        on_row(self.store.add_model_usage(ModelUsageDelta {
            run_id: row.run_id.clone(), task_id: row.task_id.clone(), agent: row.agent.clone(), model: row.model.clone(),
            provider: row.provider.clone(), day: row.day.clone(), token_source: row.token_source.clone(), credits: Some(credits),
            billable: row.billable, credit_source: Some(source.into()), ..Default::default()
        })?);
        Ok(())
    }

    pub fn finalize(&mut self, on_row: &mut dyn FnMut(RunModelUsage)) -> Result<()> {
        if self.finalized { return Ok(()); }
        self.finalized = true;
        if self.ctx.agent != "qodercli" { return Ok(()); }
        for (event, ts) in std::mem::take(&mut self.pending) { self.write_usage(&event, ts, on_row)?; }
        let rows = self.rows()?;
        if let Some(credits) = self.result_credits.filter(|_| rows.iter().all(|row| row.credits.is_none())) {
            let tokens = |row: &RunModelUsage| row.input_tokens.unwrap_or(0) as f64 + row.output_tokens.unwrap_or(0) as f64;
            let total: f64 = rows.iter().map(tokens).sum();
            if total > 0.0 {
                for row in &rows { self.add_credits(row, credits * tokens(row) / total, "reported", on_row)?; }
            } else {
                let model = self.preferred_model().unwrap_or(&self.last_model);
                let row = rows.iter().find(|row| row.model == model);
                on_row(self.store.add_model_usage(ModelUsageDelta {
                    run_id: self.ctx.run_id.clone(), task_id: self.ctx.task_id.clone(), agent: self.ctx.agent.clone(), model: model.into(),
                    provider: row.and_then(|r| r.provider.clone()), day: row.map(|r| r.day.clone()).unwrap_or_else(|| local_day_from_ms(self.result_ts)),
                    token_source: row.map(|r| r.token_source.clone()).unwrap_or_else(|| "reported".into()),
                    credits: Some(credits), billable: row.and_then(|r| r.billable), credit_source: Some("reported".into()), ..Default::default()
                })?);
            }
        }
        let prefs = read_model_prefs(self.store.paths(), &self.ctx.agent);
        for row in self.rows()? {
            if row.credits.is_some() || (row.input_tokens.is_none() && row.output_tokens.is_none()) { continue; }
            let calibrated = calibrated_rates(self.store, &self.ctx.agent, &row.model, now_ms())?;
            if let Some(rate) = effective_rate(prefs.rates.get(&row.model).unwrap_or(&ModelRates::default()), &calibrated, "credit") {
                let tokens = row.input_tokens.unwrap_or(0) as f64 + row.output_tokens.unwrap_or(0) as f64;
                self.add_credits(&row, tokens * rate / 1_000_000.0, "converted", on_row)?;
            }
        }
        Ok(())
    }
}

pub fn local_day(ts_ms: u64) -> String { local_day_from_ms(ts_ms) }

pub fn calibrated_rates(store: &Store, agent: &str, model: &str, now_ms: u64) -> Result<Vec<CalibratedRate>> {
    let since = now_ms.saturating_sub(CALIBRATION_MS);
    let per_million = |amount: f64, tokens: f64| if tokens > 0.0 { Some(amount / tokens * 1_000_000.0) } else { None };
    if agent == "qodercli" {
        let mut runs = HashSet::new();
        let (mut credits, mut tokens) = (0.0, 0.0);
        let since_day = local_day_from_ms(since);
        for row in store.list_model_usage(None, None)? {
            if row.agent != agent || row.model != model || row.day < since_day || row.credit_source.as_deref() != Some("reported") { continue; }
            if let Some(amount) = row.credits {
                runs.insert(row.run_id);
                credits += amount;
                tokens += row.input_tokens.unwrap_or(0) as f64 + row.output_tokens.unwrap_or(0) as f64;
            }
        }
        return Ok(vec![CalibratedRate { unit: "credit".into(), per1_m: per_million(credits, tokens), samples: runs.len() as u64, enough: runs.len() >= 3 }]);
    }
    if agent == "codex" || agent == "agy" {
        let samples = store.list_quota_samples(agent, since)?;
        return Ok([("5h", "pct5h"), ("week", "pctWeek")].iter().map(|(window, unit)| {
            let usable: Vec<_> = samples.iter().filter(|s| s.model == model && s.window == *window && !s.excluded).collect();
            let count = usable.iter().filter(|s| s.delta_pct > 0.0).count();
            CalibratedRate { unit: (*unit).into(), per1_m: per_million(usable.iter().map(|s| s.delta_pct).sum(), usable.iter().map(|s| s.tokens as f64).sum()), samples: count as u64, enough: count >= 5 }
        }).collect());
    }
    Ok(Vec::new())
}

pub fn effective_rate(manual: &ModelRates, calibrated: &[CalibratedRate], unit: &str) -> Option<f64> {
    let value = match unit { "credit" => manual.credit, "pct5h" => manual.pct5h, "pctWeek" => manual.pct_week, _ => return None };
    value.filter(|v| v.is_finite()).or_else(|| calibrated.iter().find(|r| r.unit == unit && r.enough).and_then(|r| r.per1_m))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelPrefs {
    pub pinned: Vec<String>,
    pub hidden: Vec<String>,
    pub rates: std::collections::BTreeMap<String, ModelRates>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredModel {
    pub id: String,
    pub label: String,
    pub reasoning_levels: Option<Vec<String>>,
    pub reasoning_default: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredModelList {
    pub ids: Vec<DiscoveredModel>,
    pub verified: bool,
    pub fetched_at: Option<u64>,
}

pub type ModelList = DiscoveredModelList;

fn valid_model_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 200 && id.as_bytes()[0].is_ascii_alphanumeric()
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._:/#@+-".contains(&b))
}

fn catalog_root(paths: &CorePaths) -> Result<Value> {
    let file = paths.model_catalog();
    let raw = match fs::read_to_string(file) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(json!({})),
        Err(_) => anyhow::bail!("Cannot read model catalog"),
    };
    let value: Value = serde_json::from_str(&raw).map_err(|_| anyhow::anyhow!("Invalid model catalog JSON"))?;
    if value.is_array() { Ok(json!({"models":value})) }
    else if value.is_object() { Ok(value) }
    else { anyhow::bail!("Invalid model catalog") }
}

pub fn read_model_prefs(paths: &CorePaths, agent: &str) -> ModelPrefs {
    let Ok(root) = catalog_root(paths) else { return ModelPrefs::default(); };
    let prefs = &root["agents"][agent];
    let ids = |key: &str| prefs[key].as_array().map(|items| items.iter().filter_map(Value::as_str)
        .filter(|id| valid_model_id(id)).map(str::to_string).collect()).unwrap_or_default();
    let mut rates = BTreeMap::new();
    if let Some(entries) = prefs["rates"].as_object() {
        for (model, value) in entries {
            if valid_model_id(model) {
                rates.insert(model.clone(), ModelRates { credit: nonnegative(&value["credit"]),
                    pct5h: nonnegative(&value["pct5h"]), pct_week: nonnegative(&value["pctWeek"]) });
            }
        }
    }
    ModelPrefs { pinned: ids("pinned"), hidden: ids("hidden"), rates }
}

/// Explicit edits may create a missing catalog, but never repair invalid JSON.
/// Unknown root fields and catalog entries survive preference changes.
pub fn update_model_pref(paths: &CorePaths, agent: &str, model: &str, patch: &Value) -> Result<ModelPrefs, FleetError> {
    if !valid_model_id(model) { return Err(FleetError::bad_request("Invalid model id")); }
    let patch = patch.as_object().ok_or_else(|| FleetError::bad_request("Invalid model preference patch"))?;
    for key in ["pinned", "hidden"] {
        if patch.get(key).is_some_and(|v| !v.is_boolean()) { return Err(FleetError::bad_request("Invalid model preference")); }
    }
    if let Some(value) = patch.get("rates").filter(|v| !v.is_null()) {
        let rates = value.as_object().ok_or_else(|| FleetError::bad_request("Invalid model rate"))?;
        if rates.iter().any(|(unit, amount)| !["credit", "pct5h", "pctWeek"].contains(&unit.as_str()) || nonnegative(amount).is_none()) {
            return Err(FleetError::bad_request("Invalid model rate"));
        }
    }
    // Serialize concurrent edits so read/modify/write cannot lose another edit.
    static EDIT_LOCK: Mutex<()> = Mutex::new(());
    let _guard = EDIT_LOCK.lock().map_err(|_| FleetError::internal("Model catalog lock unavailable"))?;
    let mut root = catalog_root(paths).map_err(|_| FleetError::internal("Cannot edit invalid or unreadable model catalog"))?;
    if !root["agents"].is_object() { root["agents"] = json!({}); }
    if !root["agents"][agent].is_object() { root["agents"][agent] = json!({}); }
    let prefs = &mut root["agents"][agent];
    for key in ["pinned", "hidden"] {
        if let Some(enabled) = patch.get(key).and_then(Value::as_bool) {
            let mut ids = prefs[key].as_array().cloned().unwrap_or_default();
            ids.retain(|id| id.as_str() != Some(model));
            if enabled { ids.push(model.into()); }
            prefs[key] = ids.into();
        }
    }
    if let Some(value) = patch.get("rates") {
        if !prefs["rates"].is_object() { prefs["rates"] = json!({}); }
        let rates = prefs["rates"].as_object_mut().expect("rates object");
        if value.is_null() { rates.remove(model); } else { rates.insert(model.to_string(), value.clone()); }
    }
    let raw = serde_json::to_string_pretty(&root).map_err(|_| FleetError::internal("Cannot serialize model catalog"))?;
    fs::write(paths.model_catalog(), format!("{raw}\n")).map_err(|_| FleetError::internal("Cannot write model catalog"))?;
    Ok(read_model_prefs(paths, agent))
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCatalogEntry {
    pub id: String,
    pub label: Option<String>,
    pub multiplier: Option<f64>,
    pub original_multiplier: Option<f64>,
    pub promo: Option<String>,
    pub context_tokens: Option<u64>,
    pub provider: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCatalog {
    pub file: PathBuf,
    pub found: bool,
    pub verified_at: Option<String>,
    pub entries: Vec<ModelCatalogEntry>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelOffer {
    pub id: String,
    pub label: String,
    pub multiplier: Option<f64>,
    pub original_multiplier: Option<f64>,
    pub promo: Option<String>,
    pub context_tokens: Option<u64>,
    pub provider: Option<String>,
    pub source: String,
}

fn text(value: &Value) -> Option<String> { value.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string) }

fn fallback<'a>(fields: &'a Value, keys: &[&str]) -> &'a Value {
    keys.iter().find_map(|key| fields.get(*key).filter(|v| !v.is_null())).unwrap_or(&Value::Null)
}

fn catalog_rate(value: &Value) -> Option<f64> {
    let rate = if let Some(value) = value.as_f64() { Some(value) } else {
        value.as_str().map(str::trim).filter(|s| decimal(s)).and_then(|s| s.parse().ok())
    };
    rate.filter(|v| v.is_finite() && *v >= 0.0 && *v <= 1000.0)
}

fn decimal(value: &str) -> bool {
    let mut parts = value.split('.');
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    digits(parts.next().unwrap_or("")) && parts.next().is_none_or(digits) && parts.next().is_none()
}

fn context_tokens(value: &Value) -> Option<u64> {
    if let Some(number) = value.as_f64().filter(|v| v.is_finite() && *v > 0.0) { return Some(number as u64); }
    let raw = value.as_str()?.trim().to_ascii_lowercase();
    let (number, scale) = if let Some(v) = raw.strip_suffix('m') { (v.trim(), 1_000_000.0) }
        else if let Some(v) = raw.strip_suffix('k') { (v.trim(), 1000.0) } else { (raw.as_str(), 1.0) };
    if !decimal(number) { return None; }
    let count = number.parse::<f64>().ok()? * scale;
    (count.is_finite() && count <= u64::MAX as f64).then_some(count.round() as u64)
}

pub fn read_model_catalog(paths: &CorePaths) -> ModelCatalog {
    let mut catalog = ModelCatalog { file: paths.model_catalog(), ..Default::default() };
    let raw = match fs::read_to_string(&catalog.file) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return catalog,
        Err(_) => { catalog.found = true; catalog.error = Some("Không đọc được file catalog (quyền truy cập).".into()); return catalog; }
    };
    catalog.found = true;
    let root = match serde_json::from_str::<Value>(&raw) {
        Ok(root) if root.is_object() => root,
        Ok(models) => json!({"models":models}),
        Err(_) => { catalog.error = Some("File model-catalog.json không phải JSON hợp lệ.".into()); return catalog; }
    };
    catalog.verified_at = text(fallback(&root, &["verifiedAt", "updatedAt", "verified_at"]));
    let rows: Vec<(String, &Value)> = match root.get("models") {
        Some(Value::Array(rows)) => rows.iter().filter(|v| v.is_object()).filter_map(|v| {
            text(&v["id"]).or_else(|| text(&v["model"])).or_else(|| text(&v["name"])).map(|id| (id, v))
        }).collect(),
        Some(Value::Object(rows)) => rows.iter().filter(|(_, v)| v.is_object()).map(|(id, v)| (text(&v["id"]).unwrap_or_else(|| id.clone()), v)).collect(),
        None => Vec::new(),
        _ => { catalog.error = Some("Mục \"models\" trong model-catalog.json phải là đối tượng hoặc mảng.".into()); return catalog; }
    };
    catalog.entries = rows.into_iter().map(|(id, v)| ModelCatalogEntry {
        label: Some(text(&v["label"]).or_else(|| text(&v["name"])).unwrap_or_else(|| id.clone())), id,
        multiplier: catalog_rate(fallback(v, &["multiplier", "rate", "credit"])),
        original_multiplier: catalog_rate(fallback(v, &["originalMultiplier", "original", "originalRate"])),
        promo: text(fallback(v, &["promo", "promoLabel"])), context_tokens: context_tokens(fallback(v, &["contextTokens", "context"])),
        provider: text(&v["provider"]),
    }).collect();
    catalog
}

pub fn model_key(value: &str) -> String { value.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect() }

pub fn apply_model_catalog(mut models: Vec<ModelOffer>, catalog: &ModelCatalog) -> Vec<ModelOffer> {
    let mut pending: Vec<(String, &ModelCatalogEntry)> = Vec::new();
    for entry in &catalog.entries {
        let key = model_key(&entry.id);
        if let Some((_, previous)) = pending.iter_mut().find(|(k, _)| *k == key) { *previous = entry; }
        else { pending.push((key, entry)); }
    }
    for model in &mut models {
        if let Some(index) = pending.iter().position(|(key, _)| *key == model_key(&model.id)) {
            let entry = pending.remove(index).1;
            let before = model.clone();
            model.multiplier = entry.multiplier.or(model.multiplier);
            model.original_multiplier = entry.original_multiplier.or(model.original_multiplier);
            model.promo = entry.promo.clone().or(model.promo.take());
            model.context_tokens = entry.context_tokens.or(model.context_tokens);
            model.provider = entry.provider.clone().or(model.provider.take());
            if *model != before { model.source = "catalog".into(); }
        }
    }
    for (_, entry) in pending {
        models.push(ModelOffer { id: entry.id.clone(), label: entry.label.clone().unwrap_or_else(|| entry.id.clone()),
            multiplier: entry.multiplier, original_multiplier: entry.original_multiplier, promo: entry.promo.clone(),
            context_tokens: entry.context_tokens, provider: entry.provider.clone(), source: "catalog".into() });
    }
    models
}

fn root_toml_model(toml: &str) -> Option<String> {
    let mut model = None;
    for line in toml.trim_start_matches('\u{feff}').lines().map(str::trim) {
        if line.starts_with('[') { break; }
        let Some((key, raw)) = line.split_once('=') else { continue; };
        if !["model", "\"model\"", "'model'"].contains(&key.trim()) { continue; }
        let raw = raw.trim();
        let value = if raw.starts_with('"') {
            let mut end = None;
            let mut escaped = false;
            for (index, c) in raw.char_indices().skip(1) {
                if c == '"' && !escaped { end = Some(index + 1); break; }
                escaped = c == '\\' && !escaped;
            }
            if let Some(end) = end {
                let trailing = raw[end..].trim();
                if trailing.is_empty() || trailing.starts_with('#') { Some(serde_json::from_str::<String>(&raw[..end]).ok()?) } else { None }
            } else { None }
        } else if let Some(raw) = raw.strip_prefix('\'') {
            raw.find('\'').and_then(|end| {
                let trailing = raw[end + 1..].trim();
                (trailing.is_empty() || trailing.starts_with('#')).then(|| raw[..end].to_string())
            })
        } else { None };
        if let Some(value) = value.filter(|v| valid_model_id(v)) { model = Some(value); }
    }
    model
}

fn codex_default_model_from(home: &Path) -> Option<String> { root_toml_model(&fs::read_to_string(home.join("config.toml")).ok()?) }

pub fn codex_default_model() -> Option<String> { codex_default_model_from(&crate::core::resolve_codex_home()?) }

fn read_json(file: &Path) -> Option<Value> {
    serde_json::from_str(fs::read_to_string(file).ok()?.trim_start_matches('\u{feff}')).ok()
}

fn discovered(id: &str, label: &str) -> DiscoveredModel {
    DiscoveredModel { id: id.into(), label: label.into(), reasoning_levels: None, reasoning_default: None }
}

fn codex_cached_models_from(home: &Path) -> Vec<DiscoveredModel> {
    let Some(value) = read_json(&home.join("models_cache.json")) else { return Vec::new(); };
    value["models"].as_array().map(|rows| rows.iter().filter_map(|row| {
        let id = row["slug"].as_str().filter(|id| valid_model_id(id))?;
        if row.get("visibility").is_some_and(|v| v != "list") { return None; }
        Some(discovered(id, text(&row["display_name"]).as_deref().unwrap_or(id)))
    }).collect()).unwrap_or_default()
}

pub fn codex_cached_models() -> Vec<DiscoveredModel> {
    crate::core::resolve_codex_home().map(|home| codex_cached_models_from(&home)).unwrap_or_default()
}

const DSH_FALLBACK_MODELS: [(&str, &str); 4] = [
    ("tokenharbor/deepseek-v4.1-flash:free", "DeepSeek V4.1 Flash (free)"),
    ("tokenharbor/deepseek-v4.1-flash-1017", "DeepSeek V4.1 Flash 1017"),
    ("deepseek-official/deepseek-flash", "DeepSeek Flash"),
    ("deepseek-account/deepseek-pro", "DeepSeek Pro"),
];

fn profile_model(yaml: &str) -> Option<String> {
    let mut inside = false;
    let mut provider = None;
    let mut model = None;
    for line in yaml.lines() {
        let trimmed = line.trim();
        if !inside {
            if let Some((key, value)) = trimmed.strip_prefix('-').map(str::trim).and_then(|s| s.split_once(':')) {
                inside = key.trim() == "id" && value.trim_start().strip_prefix("agent-default-model")
                    .is_some_and(|tail| tail.chars().next().is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_'));
            }
            continue;
        }
        if trimmed.is_empty() { continue; }
        if !line.starts_with(char::is_whitespace) || line.starts_with("- ") { break; }
        let Some((key, raw)) = trimmed.split_once(':') else { continue; };
        let value = raw.trim();
        let value = if value.starts_with(['\'', '"']) {
            let quote = value.chars().next()?;
            value[1..].split(quote).next()?.trim()
        } else { value.split('#').next()?.trim() };
        if value.is_empty() { continue; }
        match key { "provider" => provider = Some(value.to_string()), "model" => model = Some(value.to_string()), _ => {} }
    }
    let model = model?;
    let id = provider.map(|provider| format!("{provider}/{model}")).unwrap_or(model);
    valid_model_id(&id).then_some(id)
}

fn dsh_profile_model() -> Option<String> {
    if let Some(home) = crate::core::resolve_dsh_home() {
        if let Ok(yaml) = fs::read_to_string(home.join("profiles").join("headless").join("cordis.patch.yml")) {
            if let Some(model) = profile_model(&yaml) { return Some(model); }
        }
    }
    None
}

pub fn dsh_default_model_at(paths: &CorePaths, bin: &str) -> Option<String> {
    dsh_profile_model().or_else(|| list_agent_models(paths, "dsh", bin, false, now_ms()).ids.first().map(|row| row.id.clone()))
}

pub fn dsh_default_model(bin: &str) -> Option<String> {
    if let Some(model) = dsh_profile_model() { return Some(model); }
    let paths = CorePaths::resolve_default().ok()?;
    dsh_default_model_at(&paths, bin)
}

fn model_cache() -> &'static Mutex<HashMap<String, ModelList>> {
    static CACHE: OnceLock<Mutex<HashMap<String, ModelList>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_key(paths: &CorePaths, agent: &str, bin: &str) -> String {
    json!([paths.data_dir, agent, bin, match agent {
        "codex" => crate::core::resolve_codex_home(), "dsh" => crate::core::resolve_dsh_home(), _ => None,
    }, std::env::var_os("USERPROFILE").map(PathBuf::from), std::env::var_os("LOCALAPPDATA").map(PathBuf::from)]).to_string()
}

fn add_model(ids: &mut Vec<DiscoveredModel>, row: DiscoveredModel) {
    if valid_model_id(&row.id) && !ids.iter().any(|m| m.id == row.id) { ids.push(row); }
}

fn model_lines(agent: &str, stdout: &str) -> Vec<DiscoveredModel> {
    let mut ids = Vec::new();
    for raw in crate::core::quota::strip_ansi(stdout).lines() {
        let mut line = raw.trim();
        if let Some((prefix, rest)) = line.split_once(char::is_whitespace) {
            let numbered = prefix.strip_suffix(['.', ')']).is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()));
            if matches!(prefix, "-" | "*" | "•") || numbered { line = rest.trim_start(); }
        }
        let mut fields = line.splitn(2, '\t');
        let id = fields.next().unwrap_or("").trim();
        if agent == "opencode" && !id.contains('/') { continue; }
        if ["id", "name", "model", "models", "available", "usage", "context", "price", "credit"].contains(&id.to_ascii_lowercase().as_str()) { continue; }
        let label = fields.next().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(id);
        add_model(&mut ids, discovered(id, label));
    }
    ids
}

fn opencode_no_mcp_env(command: &mut Command) {
    if std::env::var("OPENCODE_CONFIG_CONTENT").is_ok_and(|v| !v.is_empty()) { return; }
    let Some(config) = crate::core::resolve_opencode_config().and_then(|p| read_json(&p)) else { return; };
    if let Some(mcp) = config["mcp"].as_object() {
        let mut off = serde_json::Map::new();
        for (name, server) in mcp {
            if server.is_object() && server["enabled"] != false {
                let mut server = server.clone(); server["enabled"] = false.into(); off.insert(name.clone(), server);
            }
        }
        if !off.is_empty() { command.env("OPENCODE_CONFIG_CONTENT", json!({"mcp":off}).to_string()); }
    }
}

fn dsh_models_command(bin: &str) -> Result<Command> {
    let mut roots = vec![std::env::current_dir().unwrap_or_default()];
    if let Ok(exe) = std::env::current_exe() { if let Some(parent) = exe.parent() { roots.push(parent.to_path_buf()); } }
    roots.push(Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap_or(Path::new("")).to_path_buf());
    if let Some(mut spec) = roots.iter().find_map(|root| dsh_bridge::resolve_default_dsh_spec(root)) {
        if !bin.is_empty() { spec.electron_exe = bin.into(); }
        let mut command = dsh_bridge::build_models_command(&spec);
        // DSH's temp storage must stay outside the launched working directory.
        let cwd = std::env::current_dir().unwrap_or_default();
        let temp = dsh_bridge::resolve_external_temp_dir(&cwd);
        fs::create_dir_all(&temp)?;
        command.env("TMP", &temp).env("TEMP", &temp).env("TMPDIR", &temp);
        return Ok(command);
    }
    anyhow::bail!("DSH bridge unavailable")
}

pub fn list_agent_models(paths: &CorePaths, agent: &str, bin: &str, refresh: bool, now_ms: u64) -> ModelList {
    let key = cache_key(paths, agent, bin);
    let previous = model_cache().lock().ok().and_then(|cache| cache.get(&key).cloned());
    if !refresh {
        if let Some(cached) = previous.as_ref().filter(|list| list.verified && list.fetched_at.is_some_and(|at| now_ms >= at && now_ms - at < CACHE_MS)) { return cached.clone(); }
    }
    let fetch = || -> Result<ModelList> {
        let mut ids = Vec::new();
        let mut verified = true;
        if agent == "codex" {
            if let Some(id) = codex_default_model() { add_model(&mut ids, discovered(&id, &id)); }
            for row in codex_cached_models() { add_model(&mut ids, row); }
            if paths.db().is_file() {
                let store = Store::open(paths.clone())?;
                for row in store.list_model_usage(None, None)? {
                    if row.agent == agent && row.model != "unknown" { add_model(&mut ids, discovered(&row.model, &row.model)); }
                }
            }
        } else {
            let mut command = if agent == "dsh" { dsh_models_command(bin)? } else {
                if bin.is_empty() { anyhow::bail!("Missing executable"); }
                let mut command = Command::new(bin);
                command.arg(if agent == "qodercli" { "--list-models" } else { "models" });
                if agent == "opencode" { opencode_no_mcp_env(&mut command); }
                command
            };
            let output = crate::core::quota::run_probe(&mut command, Duration::from_secs(if agent == "dsh" { 50 } else { 20 }), 4 * 1024 * 1024, true)?;
            if !output.ok { anyhow::bail!("Model catalog unavailable"); }
            if agent == "dsh" {
                let response = dsh_bridge::parse_models_response(&output.stdout).map_err(|_| anyhow::anyhow!("Invalid DSH catalog"))?;
                verified = response.warning.is_none();
                for row in response.items {
                    add_model(&mut ids, DiscoveredModel { id: row.id, label: row.name, reasoning_levels: Some(row.reasoning_levels), reasoning_default: row.reasoning_default });
                }
                // An empty partial result is still explicitly non-authoritative.
                if !verified { return Ok(ModelList { ids, verified, fetched_at: Some(now_ms) }); }
            } else { ids = model_lines(agent, &output.stdout); }
        }
        if ids.is_empty() { anyhow::bail!("No models listed"); }
        Ok(ModelList { ids, verified, fetched_at: Some(now_ms) })
    };
    let result = fetch().unwrap_or_else(|_| {
        let ids = previous.as_ref().map(|v| v.ids.clone()).filter(|v| !v.is_empty()).unwrap_or_else(|| {
            if agent == "dsh" { DSH_FALLBACK_MODELS.iter().map(|(id, label)| discovered(id, label)).collect() } else { Vec::new() }
        });
        ModelList { ids, verified: false, fetched_at: previous.and_then(|p| p.fetched_at) }
    });
    if let Ok(mut cache) = model_cache().lock() {
        if cache.len() >= 200 { if let Some(key) = cache.keys().next().cloned() { cache.remove(&key); } }
        cache.insert(key, result.clone());
    }
    result
}

fn is_reasoning_level(level: &str) -> bool { dsh_bridge::REASONING_LEVELS.contains(&level) }

fn unknown_reasoning() -> ReasoningOptions {
    ReasoningOptions { levels: Vec::new(), current: None, source: "Chưa có metadata thinking cho model này; dùng mặc định CLI.".into() }
}

fn codex_reasoning_from(home: &Path, model: Option<&str>) -> Option<ReasoningOptions> {
    let data = read_json(&home.join("models_cache.json"))?;
    let row = data["models"].as_array()?.iter().find(|r| r["slug"].as_str() == model);
    let levels = row.and_then(|r| r["supported_reasoning_levels"].as_array()).map(|levels| levels.iter()
        .filter_map(|r| r["effort"].as_str()).filter(|e| is_reasoning_level(e)).map(str::to_string).collect()).unwrap_or_default();
    let current = row.and_then(|r| r["default_reasoning_level"].as_str()).filter(|e| is_reasoning_level(e)).map(str::to_string);
    Some(ReasoningOptions { levels, current, source: "Codex models_cache.json".into() })
}

fn opencode_config_reasoning(config: &Value, selected: &str) -> Option<ReasoningOptions> {
    let (provider, name) = selected.split_once('/')?;
    if provider.is_empty() { return None; }
    let name = name.split('#').next()?;
    let variants = &config.get("providers").or_else(|| config.get("provider"))?[provider]["models"][name]["variants"];
    let levels = if let Some(rows) = variants.as_array() {
        rows.iter().filter(|v| v["disabled"] != true).filter_map(|v| v["id"].as_str()).filter(|e| is_reasoning_level(e)).map(str::to_string).collect::<Vec<_>>()
    } else if let Some(rows) = variants.as_object() {
        rows.iter().filter(|(id, v)| v["disabled"] != true && is_reasoning_level(id)).map(|(id, _)| id.clone()).collect()
    } else { Vec::new() };
    (!levels.is_empty()).then_some(ReasoningOptions { levels, current: None, source: "OpenCode configured model variants".into() })
}

fn qoder_reasoning(model: &str) -> ReasoningOptions {
    let name = model_key(model);
    let (levels, source): (&[&str], &str) = match name.as_str() {
        "ultimate" | "sonus" | "cantus" | "minimaxm31flash" => (&["off", "low", "medium", "high", "xhigh", "max"], "Qoder 1.1.86 /effort · 2026-11-14"),
        "qwen4maxpreview" => (&["off", "low", "high", "xhigh"], "Qoder 1.1.86 /effort · 2026-11-14"),
        "qwen38max" | "qwen38flash" => (&["off", "low", "medium", "xhigh"], "Qoder 1.1.86 /effort · 2026-11-14"),
        "kimik31pro" | "kimik28preview" | "glm53" | "deepseekflash" => (&["off", "low", "high", "max"], "Qoder 1.1.86 /effort · 2026-11-14"),
        "glm53flash" | "deepseekv4pro" => (&["off", "high", "max"], "Qoder 1.1.86 /effort · 2026-11-14"),
        "kimik3" | "deepseekv4flash" => (&["low", "high", "max"], "docs.qoder.com/cli/model · 2026-11-14"),
        "glm52" => (&["high", "max"], "docs.qoder.com/cli/model · 2026-11-14"),
        _ => return unknown_reasoning(),
    };
    ReasoningOptions { levels: levels.iter().map(|v| (*v).into()).collect(), current: None, source: source.into() }
}

fn catalog_reasoning(list: &ModelList, resolved: &str) -> ReasoningOptions {
    let mut parts = resolved.split('#');
    let base = parts.next().unwrap_or(resolved);
    let selected = parts.next();
    let row = list.ids.iter().find(|row| row.id == base);
    let levels: Vec<_> = row.and_then(|row| row.reasoning_levels.as_ref()).map(|levels| levels.iter().filter(|e| is_reasoning_level(e)).cloned().collect())
        .unwrap_or_else(|| list.ids.iter().filter_map(|row| row.id.strip_prefix(&format!("{base}#"))).filter(|e| is_reasoning_level(e)).map(str::to_string).collect());
    let current = selected.filter(|v| levels.iter().any(|e| e == v)).map(str::to_string)
        .or_else(|| row.and_then(|r| r.reasoning_default.as_ref()).filter(|v| levels.contains(v)).cloned());
    if levels.is_empty() { unknown_reasoning() } else { ReasoningOptions { levels, current, source: "CLI model catalog".into() } }
}

fn agy_effort_options(stdout: &str) -> Option<ReasoningOptions> {
    let report: Value = serde_json::from_str(stdout.trim_start_matches('\u{feff}')).ok()?;
    if report["command"]["name"] != "effort" { return None; }
    let data = &report["command"]["data"];
    let available = data["available"].as_array()?;
    Some(ReasoningOptions {
        levels: if data["adjustable"] == true { available.iter().filter_map(Value::as_str).filter(|e| is_reasoning_level(e)).map(str::to_string).collect() } else { Vec::new() },
        current: data["current"].as_str().filter(|e| is_reasoning_level(e)).map(str::to_string), source: "AGY /effort (read-only)".into(),
    })
}

pub fn reasoning_options_full(paths: &CorePaths, agent: &str, bin: &str, model: Option<&str>) -> ReasoningOptions {
    let requested = model.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let resolved = requested.or_else(|| match agent { "codex" => codex_default_model(), "dsh" => dsh_default_model_at(paths, bin), _ => None });
    if agent == "codex" {
        return crate::core::resolve_codex_home().and_then(|home| codex_reasoning_from(&home, resolved.as_deref())).unwrap_or_else(unknown_reasoning);
    }
    if agent == "opencode" {
        if let Some(options) = crate::core::resolve_opencode_config().and_then(|p| read_json(&p))
            .and_then(|config| resolved.as_deref().and_then(|m| opencode_config_reasoning(&config, m))) { return options; }
    }
    let Some(resolved) = resolved.filter(|model| valid_model_id(model)) else { return unknown_reasoning(); };
    match agent {
        "qodercli" => return qoder_reasoning(&resolved),
        "opencode" | "dsh" => return catalog_reasoning(&list_agent_models(paths, agent, bin, false, now_ms()), &resolved),
        "agy" => {}
        _ => return unknown_reasoning(),
    }
    type EffortCache = Mutex<HashMap<String, (u64, ReasoningOptions)>>;
    static CACHE: OnceLock<EffortCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = format!("{}:{resolved}", cache_key(paths, agent, bin));
    let now = now_ms();
    if let Some(options) = cache.lock().ok().and_then(|cache| cache.get(&key).filter(|(at, _)| now >= *at && now - at < CACHE_MS).map(|(_, v)| v.clone())) { return options; }
    let mut command = Command::new(bin);
    command.args(["--model", &resolved, "-p", "/effort", "--output-format", "json", "--print-timeout", "5s"]).current_dir(paths.agy_status_workspace());
    let options = crate::core::quota::run_probe(&mut command, Duration::from_secs(20), 128_000, true).ok()
        .filter(|output| output.ok).and_then(|output| agy_effort_options(&output.stdout));
    if let Some(options) = options {
        if let Ok(mut cache) = cache.lock() {
            if cache.len() >= 200 { if let Some(key) = cache.keys().next().cloned() { cache.remove(&key); } }
            cache.insert(key, (now, options.clone()));
        }
        options
    } else { unknown_reasoning() }
}

pub fn reasoning_options_with_bin(agent: &str, bin: &str, model: Option<&str>) -> ReasoningOptions {
    let Ok(paths) = CorePaths::resolve_default() else { return unknown_reasoning(); };
    reasoning_options_full(&paths, agent, bin, model)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(CorePaths);
    impl Temp {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("fleet-usage-{}", crate::core::random_uuid_v4().unwrap()));
            Self(CorePaths::from_dir(dir).unwrap())
        }
    }
    impl Drop for Temp { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0.data_dir); } }
    fn context(agent: &str, selected: Option<&str>) -> UsageContext {
        UsageContext { run_id: "run".into(), task_id: "task".into(), agent: agent.into(), selected_model: selected.map(str::to_string) }
    }
    fn at() -> u64 { crate::core::quota::parse_timestamp("2026-11-09T16:59:00Z").unwrap() }
    fn rows(store: &Store) -> Vec<RunModelUsage> { store.list_model_usage(None, None).unwrap() }

    #[test]
    fn qoder_aliases_wait_for_concrete_model_and_preserve_first_day() {
        let temp = Temp::new(); let store = Store::open(temp.0.clone()).unwrap();
        let mut recorder = UsageRecorder::new(&store, context("qodercli", None));
        let mut emitted = Vec::new();
        recorder.record(&json!({"kind":"usage","model":"qfmodel","inputTokens":2,"tokenSource":"measured"}), at(), &mut |row| emitted.push(row)).unwrap();
        assert!(rows(&store).is_empty());
        recorder.record(&json!({"kind":"model","model":"DeepSeek-Flash","source":"reported"}), at() + 120_000, &mut |row| emitted.push(row)).unwrap();
        recorder.record(&json!({"kind":"usage","model":"auto","outputTokens":3,"tokenSource":"measured"}), at() + 120_000, &mut |row| emitted.push(row)).unwrap();
        recorder.finalize(&mut |row| emitted.push(row)).unwrap();
        let row = &rows(&store)[0];
        assert_eq!(row.model, "DeepSeek-Flash"); assert_eq!(row.day, local_day_from_ms(at()));
        assert_eq!((row.input_tokens, row.output_tokens), (Some(2), Some(3)));
        assert_eq!(emitted.len(), 2);
        assert_eq!(recorder.observed_reported_models(), &["qfmodel", "DeepSeek-Flash"]);
    }

    #[test]
    fn qoder_selected_model_wins_over_all_aliases() {
        let temp = Temp::new(); let store = Store::open(temp.0.clone()).unwrap();
        let mut recorder = UsageRecorder::new(&store, context("qodercli", Some("Qwen3.8-Flash")));
        for model in ["qfmodel", "auto", "qmodel_38max", "DeepSeek-Flash"] {
            recorder.record(&json!({"kind":"usage","model":model,"outputTokens":4,"tokenSource":"measured"}), at(), &mut |_| {}).unwrap();
        }
        recorder.finalize(&mut |_| {}).unwrap();
        assert_eq!(rows(&store).len(), 1);
        assert_eq!(rows(&store)[0].model, "Qwen3.8-Flash"); assert_eq!(rows(&store)[0].output_tokens, Some(16));
        for alias in ["qfmodel", "QFMODEL", "qmodel_38max", "q_long_model_v1", "auto"] { assert!(qoder_alias(alias)); }
        for model in ["DeepSeek-Flash", "qwen4maxpreview", "unknown", "q!model"] { assert!(!qoder_alias(model)); }
    }

    #[test]
    fn unresolved_qoder_aliases_keep_original_names_at_finalize() {
        let temp = Temp::new(); let store = Store::open(temp.0.clone()).unwrap();
        let mut recorder = UsageRecorder::new(&store, context("qodercli", None));
        for model in ["qfmodel", "auto"] {
            recorder.record(&json!({"kind":"usage","model":model,"inputTokens":2}), at(), &mut |_| {}).unwrap();
        }
        assert!(rows(&store).is_empty()); recorder.finalize(&mut |_| {}).unwrap();
        assert_eq!(rows(&store).iter().map(|r| r.model.as_str()).collect::<Vec<_>>(), ["qfmodel", "auto"]);
    }

    #[test]
    fn result_credits_split_by_input_output_only_and_finalize_is_idempotent() {
        let temp = Temp::new(); let store = Store::open(temp.0.clone()).unwrap();
        update_model_pref(&temp.0, "qodercli", "a", &json!({"rates":{"credit":99}})).unwrap();
        let mut recorder = UsageRecorder::new(&store, context("qodercli", None));
        for event in [
            json!({"kind":"usage","model":"a","inputTokens":10,"outputTokens":20,"cachedInputTokens":100,"reasoningTokens":50,"tokenSource":"measured"}),
            json!({"kind":"usage","model":"b","outputTokens":10,"tokenSource":"measured"}),
            json!({"kind":"usage","model":"c","inputTokens":0,"tokenSource":"measured"}),
            json!({"kind":"usage","credits":0.5,"usageScope":"cumulative","usageId":"intermediate"}),
            json!({"kind":"usage","credits":0.1247,"usageScope":"cumulative","usageId":"result"}),
        ] { recorder.record(&event, at(), &mut |_| {}).unwrap(); }
        recorder.finalize(&mut |_| {}).unwrap(); let before = rows(&store);
        recorder.finalize(&mut |_| panic!("finalize emitted twice")).unwrap();
        assert_eq!(rows(&store), before);
        assert!((before[0].credits.unwrap() - 0.093525).abs() < 1e-12);
        assert!((before[1].credits.unwrap() - 0.031175).abs() < 1e-12);
        assert_eq!(before[2].credits, Some(0.0));
        assert!(before.iter().all(|r| r.credit_source.as_deref() == Some("reported")));
    }

    #[test]
    fn result_credits_without_tokens_use_preferred_model() {
        for selected in [Some("chosen"), None] {
            let temp = Temp::new(); let store = Store::open(temp.0.clone()).unwrap();
            let mut recorder = UsageRecorder::new(&store, context("qodercli", selected));
            for event in [json!({"kind":"model","model":"concrete","source":"reported"}),
                json!({"kind":"model","model":"auto","source":"reported"}),
                json!({"kind":"usage","usageScope":"cumulative","usageId":"result","credits":0.1247})] {
                recorder.record(&event, at(), &mut |_| {}).unwrap();
            }
            recorder.finalize(&mut |_| {}).unwrap();
            let row = &rows(&store)[0]; assert_eq!(row.model, selected.unwrap_or("concrete"));
            assert_eq!(row.input_tokens, None); assert_eq!(row.credits, Some(0.1247));
        }
    }

    #[test]
    fn reports_replace_measurements_in_either_order_without_carrying_cache() {
        for measured_first in [true, false] {
            let temp = Temp::new(); let store = Store::open(temp.0.clone()).unwrap();
            let mut recorder = UsageRecorder::new(&store, context("qodercli", None));
            let measured = json!({"kind":"usage","model":"a","inputTokens":50,"outputTokens":20,"cachedInputTokens":4,"tokenSource":"measured","attributionOnly":true});
            let reported = json!({"kind":"usage","model":"a","inputTokens":100,"outputTokens":30});
            let events = if measured_first { [&measured, &reported] } else { [&reported, &measured] };
            for event in events { recorder.record(event, at(), &mut |_| {}).unwrap(); }
            recorder.record(&json!({"kind":"usage","model":"a","tokenSource":"measured","outputTokens":4,"credits":0.5}), at(), &mut |_| {}).unwrap();
            recorder.record(&json!({"kind":"usage","model":"a","inputTokens":10,"outputTokens":5}), at(), &mut |_| {}).unwrap();
            let row = &rows(&store)[0];
            assert_eq!((row.input_tokens, row.output_tokens, row.cached_input_tokens), (Some(110), Some(35), None));
            assert_eq!(row.token_source, "reported"); assert_eq!(row.credits, Some(0.5));
        }
    }

    #[test]
    fn zero_reports_dont_suppress_meter_suffixes_and_reported_ids_dedup_per_model_provider() {
        let temp = Temp::new(); let store = Store::open(temp.0.clone()).unwrap();
        let mut recorder = UsageRecorder::new(&store, context("qodercli", None));
        for event in [json!({"kind":"usage","model":"a","inputTokens":0,"outputTokens":0}),
            json!({"kind":"usage","model":"a","credits":0.2}),
            json!({"kind":"usage","model":"a","outputTokens":4,"tokenSource":"measured","usageId":"same:measured"}),
            json!({"kind":"usage","model":"a","outputTokens":4,"tokenSource":"measured","usageId":"same:measured"})] {
            recorder.record(&event, at(), &mut |_| {}).unwrap();
        }
        assert_eq!(rows(&store)[0].output_tokens, Some(8)); assert_eq!(rows(&store)[0].input_tokens, None);
        let event = json!({"kind":"usage","model":"b","inputTokens":8,"credits":0.2,"usageId":"one"});
        recorder.record(&event, at(), &mut |_| {}).unwrap(); recorder.record(&event, at(), &mut |_| {}).unwrap();
        recorder.record(&json!({"kind":"usage","model":"b","provider":"other","inputTokens":2,"usageId":"one"}), at(), &mut |_| {}).unwrap();
        assert_eq!(rows(&store)[1].input_tokens, Some(10)); assert_eq!(rows(&store)[1].credits, Some(0.2));
    }

    #[test]
    fn credits_convert_only_when_missing_and_zero_reported_credit_blocks_result() {
        let temp = Temp::new(); let store = Store::open(temp.0.clone()).unwrap();
        update_model_pref(&temp.0, "qodercli", "a", &json!({"rates":{"credit":2}})).unwrap();
        let mut recorder = UsageRecorder::new(&store, context("qodercli", None));
        for (model, credits) in [("a", None), ("b", None), ("c", Some(0.0))] {
            let mut event = json!({"kind":"usage","model":model,"inputTokens":100_000,"outputTokens":50_000,"tokenSource":"measured"});
            if let Some(credits) = credits { event["credits"] = json!(credits); }
            recorder.record(&event, at(), &mut |_| {}).unwrap();
        }
        recorder.record(&json!({"kind":"usage","credits":0.8,"usageScope":"cumulative","usageId":"result"}), at(), &mut |_| {}).unwrap();
        recorder.finalize(&mut |_| {}).unwrap();
        let rows = rows(&store); assert_eq!(rows[0].credits, Some(0.3)); assert_eq!(rows[0].credit_source.as_deref(), Some("converted"));
        assert_eq!(rows[1].credits, None); assert_eq!(rows[2].credits, Some(0.0)); assert_eq!(rows[2].credit_source.as_deref(), Some("reported"));
    }

    #[test]
    fn other_agents_keep_reported_identity_and_ignore_cumulative_or_invalid_values() {
        let temp = Temp::new(); let store = Store::open(temp.0.clone()).unwrap();
        let mut recorder = UsageRecorder::new(&store, context("codex", Some("chosen")));
        for event in [json!({"kind":"usage","model":"auto","inputTokens":5}),
            json!({"kind":"usage","model":"auto","inputTokens":500,"usageScope":"cumulative","usageId":"result","credits":1}),
            json!({"kind":"usage","model":"bad","inputTokens":-1,"credits":-2}),
            json!({"kind":"message","text":"hello"})] { recorder.record(&event, at(), &mut |_| {}).unwrap(); }
        recorder.finalize(&mut |_| {}).unwrap();
        let rows = rows(&store); assert_eq!(rows.len(), 1); assert_eq!(rows[0].model, "auto");
        assert_eq!(rows[0].input_tokens, Some(5)); assert_eq!(rows[0].credits, None);
    }

    #[test]
    fn prefs_read_without_creating_and_reject_corruption_or_invalid_rates() {
        let temp = Temp::new();
        assert_eq!(read_model_prefs(&temp.0, "qodercli"), ModelPrefs::default()); assert!(!temp.0.model_catalog().exists());
        let original = json!({"verifiedAt":"2026-11-14","models":[{"id":"m","multiplier":1}],"custom":true});
        fs::write(temp.0.model_catalog(), original.to_string()).unwrap();
        let prefs = update_model_pref(&temp.0, "qodercli", "m", &json!({"pinned":true,"hidden":true,"rates":{"credit":0,"pct5h":2,"pctWeek":3}})).unwrap();
        assert_eq!(prefs.pinned, ["m"]); assert_eq!(prefs.hidden, ["m"]); assert_eq!(prefs.rates["m"].credit, Some(0.0));
        update_model_pref(&temp.0, "qodercli", "m", &json!({"pinned":true,"hidden":false})).unwrap();
        let root = read_json(&temp.0.model_catalog()).unwrap(); assert_eq!(root["models"], original["models"]); assert_eq!(root["custom"], true);
        let prefs = update_model_pref(&temp.0, "qodercli", "m", &json!({"rates":null})).unwrap(); assert!(prefs.rates.is_empty()); assert_eq!(prefs.pinned.len(), 1);
        let before = fs::read(temp.0.model_catalog()).unwrap();
        for patch in [json!({"rates":{"credit":-1}}), json!({"rates":{"bad":1}}), json!({"rates":{"credit":"2"}}), json!({"pinned":null})] {
            assert!(update_model_pref(&temp.0, "qodercli", "m", &patch).is_err());
        }
        assert!(update_model_pref(&temp.0, "qodercli", "bad model", &json!({})).is_err()); assert_eq!(fs::read(temp.0.model_catalog()).unwrap(), before);
        for raw in ["{broken", "null", "42"] {
            fs::write(temp.0.model_catalog(), raw).unwrap();
            assert_eq!(read_model_prefs(&temp.0, "qodercli"), ModelPrefs::default());
            assert!(update_model_pref(&temp.0, "qodercli", "m", &json!({"pinned":true})).is_err());
            assert_eq!(fs::read_to_string(temp.0.model_catalog()).unwrap(), raw);
        }
    }

    #[test]
    fn prefs_filter_invalid_ids_rates_and_accept_legacy_array_catalog() {
        let temp = Temp::new();
        fs::write(temp.0.model_catalog(), json!({"agents":{"qodercli":{"pinned":["ok","bad id",3],"rates":{"ok":{"credit":0,"pct5h":-1,"pctWeek":"3"},"bad id":{"credit":1}}}}}).to_string()).unwrap();
        let prefs = read_model_prefs(&temp.0, "qodercli"); assert_eq!(prefs.pinned, ["ok"]); assert_eq!(prefs.rates.len(), 1);
        assert_eq!(prefs.rates["ok"], ModelRates { credit: Some(0.0), ..Default::default() });
        fs::write(temp.0.model_catalog(), "[{\"id\":\"m\",\"rate\":0}]").unwrap();
        update_model_pref(&temp.0, "qodercli", "m", &json!({"pinned":true})).unwrap();
        assert_eq!(read_model_catalog(&temp.0).entries[0].multiplier, Some(0.0));
    }

    #[test]
    fn catalog_merge_keeps_unknowns_and_overrides_only_usable_fields() {
        let temp = Temp::new(); assert!(!read_model_catalog(&temp.0).found); assert!(!temp.0.model_catalog().exists());
        fs::write(temp.0.model_catalog(), json!({"verified_at":" 2026-11-14 ","models":{
            "Qwen3.8-Max":{"rate":"0","original":"2.5","context":"1.5M","provider":"p","promoLabel":"Sale"},
            "unknown":{"multiplier":"garbage","context":"32k"},"too-big":{"rate":1001}
        }}).to_string()).unwrap();
        let catalog = read_model_catalog(&temp.0); assert!(catalog.error.is_none()); assert_eq!(catalog.verified_at.as_deref(), Some("2026-11-14"));
        let models = apply_model_catalog(vec![ModelOffer { id:"qwen3.8 MAX".into(), label:"CLI label".into(), multiplier:Some(1.0), source:"cli".into(), ..Default::default() }], &catalog);
        assert_eq!(models[0].label, "CLI label"); assert_eq!(models[0].multiplier, Some(0.0)); assert_eq!(models[0].source, "catalog");
        assert_eq!(models[0].context_tokens, Some(1_500_000));
        assert!(models.iter().find(|m| m.id == "unknown").unwrap().multiplier.is_none());
        fs::write(temp.0.model_catalog(), "{invalid").unwrap(); assert!(read_model_catalog(&temp.0).error.is_some());
        fs::write(temp.0.model_catalog(), "{\"models\":12}").unwrap(); assert!(read_model_catalog(&temp.0).error.is_some());
    }

    #[test]
    fn codex_default_model_uses_root_scalar_only_and_cache_skips_hidden() {
        let temp = Temp::new(); let home = &temp.0.data_dir;
        fs::write(home.join("config.toml"), "\u{feff}# comment\nmodel = 'root' # chosen\n\"model\" = \"gpt-6.1-sol\"\n[profiles.other]\nmodel = 'profile'\n").unwrap();
        assert_eq!(codex_default_model_from(home).as_deref(), Some("gpt-6.1-sol"));
        for toml in ["[profile]\nmodel = 'wrong'", "model = \"\"\"multiline\"\"\"", "model = 42", "model = 'bad id'", "model = \"bad\\nmodel\""] { assert_eq!(root_toml_model(toml), None); }
        assert_eq!(root_toml_model("'model' = 'literal' #comment").as_deref(), Some("literal"));
        assert_eq!(root_toml_model("model = 'valid'\nmodel = \"invalid\\q\""), None);
        let cache = json!({"models":[{"slug":"m1","display_name":" Friendly ","visibility":"list"},
            {"slug":"m2"},{"slug":"m3","visibility":"hidden"},{"slug":"bad id"},
            {"slug":"m4","visibility":null},{"slug":"m5","display_name":" "}]});
        fs::write(home.join("models_cache.json"), format!("\u{feff}{cache}")).unwrap();
        let models = codex_cached_models_from(home);
        assert_eq!(models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["m1", "m2", "m5"]);
        assert_eq!(models[0].label, "Friendly"); assert_eq!(models[2].label, "m5");
        fs::write(home.join("models_cache.json"), "bad").unwrap(); assert!(codex_cached_models_from(home).is_empty());
    }

    #[test]
    fn model_list_ttl_refresh_stale_fallback_and_line_parsers() {
        let temp = Temp::new(); let bin = "missing-model-probe.exe"; let now = 1_000;
        let key = cache_key(&temp.0, "qodercli", bin);
        let previous = ModelList { ids:vec![discovered("m", "M")], verified:true, fetched_at:Some(now) };
        model_cache().lock().unwrap().insert(key, previous.clone());
        assert_eq!(list_agent_models(&temp.0, "qodercli", bin, false, now + CACHE_MS - 1), previous);
        let stale = list_agent_models(&temp.0, "qodercli", bin, false, now + CACHE_MS);
        assert!(!stale.verified); assert_eq!(stale.fetched_at, Some(now)); assert_eq!(stale.ids, previous.ids);
        assert!(!list_agent_models(&temp.0, "qodercli", bin, true, now).verified);
        let dsh = list_agent_models(&temp.0, "dsh", bin, true, now); assert!(!dsh.verified); assert_eq!(dsh.ids.len(), 4);
        let lines = "\x1b[32mModels\x1b[0m\n- provider/model\tNice\n1. provider/other\nprovider/model\tduplicate\nnot a model\n";
        let models = model_lines("opencode", lines); assert_eq!(models.len(), 2); assert_eq!(models[0].label, "Nice");
        assert_eq!(model_lines("qodercli", "available\n• Qwen4-Max-Preview\n")[0].id, "Qwen4-Max-Preview");
    }

    #[test]
    fn reasoning_tables_codex_variants_dsh_and_agy_metadata() {
        let temp = Temp::new();
        for model in ["Ultimate", "Sonus", "Cantus", "Qwen4-Max-Preview", "Qwen3.8-Max", "Qwen3.8-Flash", "Kimi-K3.1-Pro", "Kimi-K2.8-Preview", "GLM-5.3", "GLM-5.3-Flash", "DeepSeek-V4-Pro", "DeepSeek-Flash", "MiniMax-M3.1-Flash", "Kimi-K3", "GLM-5.2", "DeepSeek-V4-Flash"] {
            assert!(!reasoning_options_full(&temp.0, "qodercli", "", Some(model)).levels.is_empty(), "{model}");
        }
        assert!(reasoning_options_full(&temp.0, "qodercli", "", Some("new-unknown")).levels.is_empty());
        fs::write(temp.0.data_dir.join("models_cache.json"), json!({"models":[{"slug":"gpt","supported_reasoning_levels":[{"effort":"high"},{"effort":"invented"}],"default_reasoning_level":"high"}]}).to_string()).unwrap();
        assert_eq!(codex_reasoning_from(&temp.0.data_dir, Some("gpt")).unwrap().levels, ["high"]);
        for variants in [json!({"low":{},"high":{"disabled":true},"invented":{}}), json!([{"id":"low"},{"id":"high","disabled":true},{"id":"invented"}])] {
            for key in ["provider", "providers"] {
                let config = json!({key:{"p":{"models":{"m":{"variants":variants}}}}});
                assert_eq!(opencode_config_reasoning(&config, "p/m#low").unwrap().levels, ["low"]);
            }
        }
        let response = dsh_bridge::parse_models_response(r#"{"items":[{"id":"p/m","label":"DSH model","reasoningLevels":["off","low","high","max"],"reasoningDefault":"high"}]}"#).unwrap();
        let row = &response.items[0];
        let list = ModelList { ids:vec![DiscoveredModel { id:row.id.clone(), label:row.name.clone(), reasoning_levels:Some(row.reasoning_levels.clone()), reasoning_default:row.reasoning_default.clone() }], ..Default::default() };
        assert_eq!(catalog_reasoning(&list, "p/m").current.as_deref(), Some("high"));
        assert_eq!(catalog_reasoning(&list, "p/m#off").current.as_deref(), Some("off"));
        let effort = json!({"command":{"name":"effort","data":{"available":["low","high","invented"],"current":"high","adjustable":true}}});
        let options = agy_effort_options(&effort.to_string()).unwrap(); assert_eq!(options.levels, ["low","high"]); assert_eq!(options.current.as_deref(), Some("high"));
        assert!(agy_effort_options("{invalid").is_none());
    }

    #[test]
    fn dsh_headless_profile_model_only() {
        assert_eq!(profile_model("- id: agent-default-model\n  provider: p\n  model: m\n- id: another\n  model: wrong").as_deref(), Some("p/m"));
        assert_eq!(profile_model("- id: agent-default-model\n  model: 'p/m' # comment\n").as_deref(), Some("p/m"));
        assert_eq!(profile_model("- id: unrelated\n  model: wrong\n"), None);
        assert_eq!(profile_model("- id:  agent-default-model # default\n\n  provider: p\n  model: m\n").as_deref(), Some("p/m"));
    }

    #[test]
    fn calibration_uses_only_real_credits_and_enough_usable_quota_samples() {
        let temp = Temp::new(); let store = Store::open(temp.0.clone()).unwrap();
        let now = now_ms();
        for i in 0..4 {
            store.add_model_usage(ModelUsageDelta { run_id:format!("r{i}"), task_id:"t".into(), agent:"qodercli".into(), model:"m".into(), day:local_day_from_ms(now),
                input_tokens:Some(100_000), output_tokens:Some(50_000), token_source:"measured".into(), credits:Some(if i == 3 { 99.0 } else { 0.3 }),
                credit_source:Some(if i == 3 { "converted" } else { "reported" }.into()), ..Default::default() }).unwrap();
        }
        let rates = calibrated_rates(&store, "qodercli", "m", now).unwrap();
        assert_eq!(rates[0].samples, 3); assert!(rates[0].enough); assert!((rates[0].per1_m.unwrap() - 2.0).abs() < 1e-12);
        assert_eq!(effective_rate(&ModelRates { credit:Some(0.0), ..Default::default() }, &rates, "credit"), Some(0.0));
        assert!((effective_rate(&ModelRates::default(), &rates, "credit").unwrap() - 2.0).abs() < 1e-12);
        let mut recorder = UsageRecorder::new(&store, context("qodercli", None));
        recorder.record(&json!({"kind":"usage","model":"m","inputTokens":100_000,"outputTokens":50_000,"tokenSource":"measured"}), now, &mut |_| {}).unwrap();
        recorder.finalize(&mut |_| {}).unwrap();
        let converted = rows(&store).into_iter().find(|r| r.run_id == "run").unwrap();
        assert!((converted.credits.unwrap() - 0.3).abs() < 1e-12);
        assert_eq!(converted.credit_source.as_deref(), Some("converted"));
        assert_eq!(calibrated_rates(&store, "qodercli", "m", now).unwrap()[0].samples, 3);
        for i in 0..6 {
            store.add_quota_sample(crate::core::store::QuotaSampleInput { run_id:format!("r{i}"), agent:"codex".into(), model:"gpt".into(), window:"5h".into(),
                delta_pct:0.5, tokens:100_000, after_at:now, excluded:i == 5, ..Default::default() }).unwrap();
        }
        let rates = calibrated_rates(&store, "codex", "gpt", now).unwrap(); assert_eq!(rates[0].samples, 5); assert!(rates[0].enough); assert_eq!(rates[0].per1_m, Some(5.0));
        assert_eq!(rates[1].per1_m, None); assert!(!rates[1].enough);
        assert!(calibrated_rates(&store, "fake", "m", now).unwrap().is_empty());
    }
}
