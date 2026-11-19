//! Pure evaluation and calendar-day usage engines; Store integration belongs to Wave 2.
#![allow(dead_code)]

use crate::core::{FleetError, local_day_from_ms};
use crate::protocol::*;
use std::collections::{BTreeMap, BTreeSet};

/// Events are required to verify Qoder identity independently of token attribution.
/// Reviews use Store ordering (oldest first); the last review for each run wins.
#[derive(Default)]
pub struct EvalInputs<'a> {
    pub runs: &'a [Run],
    pub usage: &'a [RunModelUsage],
    pub reviews: &'a [TaskReview],
    pub benches: &'a [BenchScore],
    pub events: &'a [StoredEvent],
}
#[derive(Default)]
pub struct UsageReportInputs<'a> {
    pub runs: &'a [Run],
    pub usage: &'a [RunModelUsage],
}

pub fn canonical_model(model: &str, prices: &ModelPrices, agent: Option<&str>) -> String {
    if let Some(agent) = agent.filter(|s| !s.is_empty()) {
        let scoped = format!("{agent}:{model}");
        if prices.models.contains_key(&scoped) {
            return scoped;
        }
        if let Some((key, _)) = prices
            .models
            .iter()
            .find(|(_, p)| p.aliases.as_ref().is_some_and(|a| a.contains(&scoped)))
        {
            return key.clone();
        }
    }
    prices
        .models
        .iter()
        .find(|(_, p)| {
            p.aliases
                .as_ref()
                .is_some_and(|a| a.iter().any(|a| a == model))
        })
        .map_or_else(|| model.to_owned(), |(key, _)| key.clone())
}
pub fn eval_identity(agent: Option<&str>, provider: Option<&str>, model: &str) -> String {
    serde_json::to_string(&(agent, provider, model)).expect("string tuple serializes")
}
pub fn is_generic_model_name(model: &str) -> bool {
    let m = model.trim().to_lowercase();
    matches!(m.as_str(), "unknown" | "auto" | "dsh-profile") || m.starts_with("qmodel_")
}
fn generic_model(model: &str) -> bool {
    let m = model.trim().to_lowercase();
    is_generic_model_name(&m) || m == "dsh" || m.starts_with("qmodel")
}
fn finite(n: f64) -> bool {
    n.is_finite() && n >= 0.0
}
pub fn has_configured_price(price: Option<&ModelPrice>) -> bool {
    price.is_some_and(|p| {
        [p.input, p.cached_input, p.output, p.user_score.flatten()]
            .iter()
            .any(|v| v.is_some_and(finite))
            || p.equivalent_of
                .as_ref()
                .is_some_and(|v| !v.trim().is_empty())
    })
}
pub fn resolve_market_price<'a>(
    model: &str,
    prices: &'a ModelPrices,
    agent: Option<&str>,
) -> Option<&'a ModelPrice> {
    let mut current = canonical_model(model, prices, agent);
    let mut seen = BTreeSet::new();
    while let Some(price) = prices.models.get(&current) {
        if !seen.insert(current.clone()) {
            return None;
        }
        let legacy = matches!(price.billing.as_deref(), Some("free" | "included"));
        let rates = [price.input, price.cached_input, price.output];
        if rates
            .iter()
            .any(|v| v.is_some_and(|n| finite(n) && n > 0.0))
            || !legacy && rates.iter().any(|v| v.is_some_and(finite))
        {
            return Some(price);
        }
        if let Some(next) = &price.equivalent_of {
            current = canonical_model(next, prices, agent);
        } else {
            return if legacy { None } else { Some(price) };
        }
    }
    None
}
fn estimate_api_cost(tokens: &EvalTokens, price: &ModelPrice) -> Option<f64> {
    let input = tokens.input?;
    let output = tokens.output?;
    let cached = match tokens.cached {
        Some(cached) => cached,
        None if input == 0 || price.input == price.cached_input => 0,
        None => return None,
    };
    if cached > input {
        return None;
    }
    let mut sum = 0.0;
    for (count, rate) in [
        (input - cached, price.input),
        (cached, price.cached_input),
        (output, price.output),
    ] {
        if count > 0 {
            sum += count as f64 * rate.filter(|n| finite(*n))?;
        }
    }
    Some(sum / 1_000_000.0)
}
pub fn estimate_cost(tokens: &EvalTokens, price: Option<&ModelPrice>) -> Option<f64> {
    let price = price?;
    if matches!(price.billing.as_deref(), Some("free" | "included")) {
        return Some(0.0);
    }
    estimate_api_cost(tokens, price)
}
pub fn estimate_market_cost(
    tokens: &EvalTokens,
    model: &str,
    prices: &ModelPrices,
    agent: Option<&str>,
) -> Option<f64> {
    estimate_api_cost(tokens, resolve_market_price(model, prices, agent)?)
}
pub fn tokens_per_second(
    input: Option<u64>,
    output: Option<u64>,
    duration_ms: Option<u64>,
) -> EvalSpeed {
    let Some(ms) = duration_ms.filter(|ms| *ms >= 5_000) else {
        return EvalSpeed::default();
    };
    let secs = ms as f64 / 1_000.0;
    EvalSpeed {
        out_tps: output.map(|n| n as f64 / secs),
        total_tps: input.zip(output).map(|(i, o)| (i as f64 + o as f64) / secs),
        samples: 0,
    }
}
pub fn median(values: &[f64]) -> Option<f64> {
    let mut sorted: Vec<_> = values.iter().copied().filter(|n| finite(*n)).collect();
    sorted.sort_by(f64::total_cmp);
    let n = sorted.len();
    if n == 0 {
        None
    } else if n % 2 == 1 {
        Some(sorted[n / 2])
    } else {
        Some((sorted[n / 2 - 1] + sorted[n / 2]) / 2.0)
    }
}
/// Components are review, success, speed, cost, normalized to [0, 1].
/// Missing components redistribute their weights.
pub fn rank_score(components: [Option<f64>; 4], weights: &RankWeights) -> Option<f64> {
    let mut total = 0.0;
    let mut weight = 0.0;
    for (value, w) in
        components
            .into_iter()
            .zip([weights.review, weights.success, weights.speed, weights.cost])
    {
        if let Some(v) = value.filter(|v| finite(*v))
            && finite(w)
            && w > 0.0
        {
            total += v.min(1.0) * w;
            weight += w;
        }
    }
    (weight > 0.0).then(|| total / weight * 10.0)
}
fn add_known(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    if a.is_none() && b.is_none() {
        None
    } else {
        Some(a.unwrap_or(0) + b.unwrap_or(0))
    }
}
fn add_tokens(a: &mut EvalTokens, b: &EvalTokens) {
    a.input = add_known(a.input, b.input);
    a.cached = add_known(a.cached, b.cached);
    a.output = add_known(a.output, b.output);
    a.total = add_known(a.total, b.total);
}
fn tokens_of(input: Option<u64>, cached: Option<u64>, output: Option<u64>) -> EvalTokens {
    EvalTokens {
        input,
        cached,
        output,
        total: input.zip(output).map(|(i, o)| i + o),
    }
}
struct Entry<'a> {
    run: &'a Run,
    model: String,
    provider: Option<String>,
    tokens: EvalTokens,
    credits: Option<f64>,
    reported: bool,
    single: bool,
    day: String,
}
fn run_entries<'a>(
    run: &'a Run,
    usage: &[&RunModelUsage],
    prices: &ModelPrices,
    now: u64,
) -> Vec<Entry<'a>> {
    if usage.is_empty() {
        return vec![Entry {
            run,
            model: canonical_model(
                run.model.as_deref().unwrap_or("unknown"),
                prices,
                Some(&run.agent),
            ),
            provider: None,
            tokens: tokens_of(run.input_tokens, None, run.output_tokens),
            credits: None,
            reported: false,
            single: true,
            day: local_day_from_ms(run.ended_at.or(run.started_at).unwrap_or(now)),
        }];
    }
    // Preserve first-seen group order, as Node Map does.
    let mut groups: Vec<(String, Option<String>, Vec<&RunModelUsage>)> = Vec::new();
    for row in usage {
        let model = canonical_model(&row.model, prices, Some(&run.agent));
        if let Some((_, _, rows)) = groups
            .iter_mut()
            .find(|(m, p, _)| *m == model && *p == row.provider)
        {
            rows.push(row);
        } else {
            groups.push((model, row.provider.clone(), vec![row]));
        }
    }
    let single = groups.len() == 1;
    groups
        .into_iter()
        .map(|(model, provider, rows)| {
            let mut tokens = EvalTokens::default();
            let mut credits = None;
            for row in &rows {
                add_tokens(
                    &mut tokens,
                    &tokens_of(row.input_tokens, row.cached_input_tokens, row.output_tokens),
                );
                if let Some(c) = row.credits {
                    credits = Some(credits.unwrap_or(0.0) + c);
                }
            }
            Entry {
                run,
                model,
                provider,
                tokens,
                credits,
                reported: rows.iter().all(|r| r.token_source == "reported"),
                single,
                day: rows.iter().map(|r| r.day.clone()).min().unwrap(),
            }
        })
        .collect()
}
fn entry_cost(entry: &Entry<'_>, prices: &ModelPrices) -> (Option<f64>, Option<f64>, &'static str) {
    let price = prices.models.get(&entry.model);
    let priced = estimate_market_cost(&entry.tokens, &entry.model, prices, Some(&entry.run.agent));
    let credit_rate = prices
        .credits
        .get(&entry.run.agent)
        .and_then(|p| p.usd_per_credit);
    let (usd, basis) = if priced.is_some() {
        (priced, "price")
    } else if let Some((c, r)) = entry
        .credits
        .zip(credit_rate)
        .filter(|(c, r)| *c > 0.0 && *r > 0.0)
    {
        (Some(c * r), "credit")
    } else if entry.single && entry.run.cost_usd.is_some_and(|c| c > 0.0) {
        (entry.run.cost_usd, "reported")
    } else {
        (None, "none")
    };
    let equivalent = estimate_market_cost(
        &entry.tokens,
        price
            .and_then(|p| p.equivalent_of.as_deref())
            .unwrap_or(&entry.model),
        prices,
        Some(&entry.run.agent),
    );
    (usd, equivalent, basis)
}
#[derive(Default)]
struct DailyAgg {
    tokens: EvalTokens,
    usd_sum: f64,
    usd_known: u64,
    eq_sum: f64,
    eq_known: u64,
    entries: u64,
}
struct Agg {
    agent: String,
    provider: Option<String>,
    model: String,
    runs: u64,
    finished: u64,
    success_denom: u64,
    success_num: u64,
    durations: Vec<f64>,
    tokens: EvalTokens,
    speed_out: Vec<f64>,
    speed_total: Vec<f64>,
    speed_samples: u64,
    review: EvalReviewSummary,
    score_sum: f64,
    usd_sum: f64,
    usd_known: u64,
    eq_sum: f64,
    eq_known: u64,
    bases: BTreeSet<String>,
    verified: bool,
    reviews: Vec<TaskReview>,
    daily: BTreeMap<String, DailyAgg>,
}
impl Agg {
    fn new(agent: &str, provider: Option<String>, model: String) -> Self {
        Self {
            agent: agent.into(),
            provider,
            model,
            runs: 0,
            finished: 0,
            success_denom: 0,
            success_num: 0,
            durations: vec![],
            tokens: EvalTokens::default(),
            speed_out: vec![],
            speed_total: vec![],
            speed_samples: 0,
            review: EvalReviewSummary::default(),
            score_sum: 0.0,
            usd_sum: 0.0,
            usd_known: 0,
            eq_sum: 0.0,
            eq_known: 0,
            bases: BTreeSet::new(),
            verified: true,
            reviews: vec![],
            daily: BTreeMap::new(),
        }
    }
    fn accumulate(&mut self, entry: &Entry<'_>, review: Option<&TaskReview>, prices: &ModelPrices) {
        let run = entry.run;
        self.runs += 1;
        self.verified &= entry.reported && !generic_model(&entry.model);
        add_tokens(&mut self.tokens, &entry.tokens);
        if matches!(run.status.as_str(), "done" | "failed" | "timeout") {
            self.finished += 1;
            if let Some(ms) = run.duration_ms {
                self.durations.push(ms as f64);
            }
            if !matches!(run.error_category.as_deref(), Some("quota" | "auth")) {
                self.success_denom += 1;
                if run.status == "done"
                    && run.check_passed != Some(false)
                    && run.error_category.is_none()
                {
                    self.success_num += 1;
                }
            }
        }
        if entry.single
            && run.status == "done"
            && run.error_category.is_none()
            && run.check_passed != Some(false)
        {
            let speed = tokens_per_second(entry.tokens.input, entry.tokens.output, run.duration_ms);
            if speed.out_tps.is_some() || speed.total_tps.is_some() {
                self.speed_samples += 1;
            }
            self.speed_out.extend(speed.out_tps);
            self.speed_total.extend(speed.total_tps);
        }
        let (usd, eq, basis) = entry_cost(entry, prices);
        if let Some(n) = usd {
            self.usd_sum += n;
            self.usd_known += 1;
            self.bases.insert(basis.into());
        }
        if let Some(n) = eq {
            self.eq_sum += n;
            self.eq_known += 1;
        }
        if let Some(r) = review {
            self.reviews.push(r.clone());
            self.review.count += 1;
            self.review.defects += r.defects;
            if let Some(score) = r.score {
                self.review.scored += 1;
                self.score_sum += score;
            }
            match r.verdict.as_str() {
                "pass" => self.review.pass += 1,
                "partial" => self.review.partial += 1,
                "fail" => self.review.fail += 1,
                _ => {}
            }
        }
        let d = self.daily.entry(entry.day.clone()).or_default();
        add_tokens(&mut d.tokens, &entry.tokens);
        d.entries += 1;
        if let Some(n) = usd {
            d.usd_sum += n;
            d.usd_known += 1;
        }
        if let Some(n) = eq {
            d.eq_sum += n;
            d.eq_known += 1;
        }
    }
    fn to_row(&self, bench: Vec<BenchScore>, prices: &ModelPrices) -> EvalRow {
        let price_key = canonical_model(&self.model, prices, Some(&self.agent));
        let resolved = resolve_market_price(&self.model, prices, Some(&self.agent));
        let mut warnings = vec![];
        if !self.verified {
            warnings.push("Model identity not verified".into());
        }
        if self.usd_known < self.runs {
            warnings.push("Cost coverage is partial".into());
        }
        let mut review = self.review.clone();
        review.avg_score = (review.scored > 0).then(|| self.score_sum / review.scored as f64);
        let usd = (self.usd_known > 0).then_some(self.usd_sum);
        let basis = if self.bases.is_empty() {
            "none"
        } else if self.bases.len() == 1 {
            self.bases.first().unwrap().as_str()
        } else if self.bases.contains("reported") {
            "reported"
        } else {
            "price"
        };
        EvalRow {
            id: eval_identity(Some(&self.agent), self.provider.as_deref(), &self.model),
            model: self.model.clone(),
            agent: Some(self.agent.clone()),
            provider: self.provider.clone(),
            price_key: Some(price_key.clone()),
            price_configured: Some(resolved.is_some_and(|p| {
                [p.input, p.cached_input, p.output]
                    .iter()
                    .any(Option::is_some)
            })),
            user_score: prices
                .models
                .get(&price_key)
                .or(resolved)
                .and_then(|p| p.user_score.flatten()),
            identity_verified: self.verified,
            runs: self.runs,
            success_rate: (self.success_denom > 0)
                .then(|| self.success_num as f64 / self.success_denom as f64),
            avg_duration_ms: (!self.durations.is_empty())
                .then(|| self.durations.iter().sum::<f64>() / self.durations.len() as f64),
            tokens: self.tokens.clone(),
            speed: EvalSpeed {
                out_tps: median(&self.speed_out),
                total_tps: median(&self.speed_total),
                samples: self.speed_samples,
            },
            review,
            bench,
            cost: EvalCost {
                usd,
                equivalent_usd: (self.runs > 0 && self.eq_known == self.runs)
                    .then_some(self.eq_sum),
                basis: basis.into(),
                per_run_usd: if self.runs > 0 && self.usd_known == self.runs {
                    usd.map(|u| u / self.runs as f64)
                } else {
                    None
                },
                coverage: self.usd_known,
                total_runs: self.runs,
            },
            rank: None,
            rank_score: None,
            provisional: true,
            warnings,
        }
    }
}
fn effective_cost(row: &EvalRow) -> Option<f64> {
    if row.cost.coverage != row.cost.total_runs {
        return None;
    }
    row.cost
        .usd
        .zip(row.tokens.total)
        .filter(|(_, t)| *t > 0)
        .map(|(u, t)| u / t as f64 * 1_000_000.0)
}
fn build_eval(
    inputs: &EvalInputs<'_>,
    prices: &ModelPrices,
    days: u64,
    category: Option<&str>,
    all: bool,
    now: u64,
) -> (EvalResponse, BTreeMap<String, EvalDetail>) {
    let since = now as i128 - days as i128 * 86_400_000;
    let mut latest = BTreeMap::new();
    for r in inputs.reviews {
        latest.insert(r.run_id.as_str(), r);
    }
    let mut usage: BTreeMap<&str, Vec<&RunModelUsage>> = BTreeMap::new();
    for u in inputs.usage {
        usage.entry(&u.run_id).or_default().push(u);
    }
    let mut aggs: BTreeMap<String, Agg> = BTreeMap::new();
    for run in inputs.runs {
        if !run
            .ended_at
            .or(run.started_at)
            .is_some_and(|ts| ts as i128 >= since)
        {
            continue;
        }
        let review = latest.get(run.id.as_str()).copied();
        if category.is_some() && review.and_then(|r| r.category.as_deref()) != category {
            continue;
        }
        let reported: BTreeSet<_> = inputs
            .events
            .iter()
            .filter(|e| e.run_id == run.id)
            .filter_map(|e| {
                let v = &e.event;
                if v["kind"] != "model" || v["source"] != "reported" {
                    return None;
                }
                v["model"]
                    .as_str()
                    .filter(|m| !generic_model(m))
                    .map(|m| canonical_model(m, prices, Some(&run.agent)))
            })
            .collect();
        for mut entry in run_entries(
            run,
            usage.get(run.id.as_str()).map_or(&[], Vec::as_slice),
            prices,
            now,
        ) {
            if run.agent == "qodercli" {
                entry.reported =
                    reported.contains(&entry.model) && (!entry.single || reported.len() == 1);
            }
            let matching = review.filter(|r| match &r.model {
                Some(model) => {
                    canonical_model(model, prices, Some(&run.agent)) == entry.model
                        && r.provider == entry.provider
                }
                None => entry.single,
            });
            let id = eval_identity(Some(&run.agent), entry.provider.as_deref(), &entry.model);
            aggs.entry(id)
                .or_insert_with(|| {
                    Agg::new(&run.agent, entry.provider.clone(), entry.model.clone())
                })
                .accumulate(&entry, matching, prices);
        }
    }
    let benches: Vec<_> = inputs
        .benches
        .iter()
        .map(|b| {
            let mut b = b.clone();
            b.model = canonical_model(&b.model, prices, b.agent.as_deref());
            b
        })
        .collect();
    let mut rows = vec![];
    let mut details = BTreeMap::new();
    let mut finished = BTreeMap::new();
    for (id, agg) in aggs {
        let matching = benches
            .iter()
            .filter(|b| {
                b.model == agg.model
                    && b.agent.as_ref().is_none_or(|a| *a == agg.agent)
                    && b.provider
                        .as_ref()
                        .is_none_or(|p| Some(p) == agg.provider.as_ref())
            })
            .cloned()
            .collect();
        let row = agg.to_row(matching, prices);
        finished.insert(id.clone(), agg.finished);
        let mut reviews = agg.reviews;
        reviews.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        let daily = agg
            .daily
            .into_iter()
            .map(|(day, d)| EvalDaily {
                day,
                tokens: d.tokens,
                cost_usd: (d.usd_known == d.entries).then_some(d.usd_sum),
                equivalent_usd: (d.eq_known == d.entries).then_some(d.eq_sum),
            })
            .collect();
        details.insert(
            id,
            EvalDetail {
                row: row.clone(),
                reviews,
                daily,
            },
        );
        rows.push(row);
    }
    if all {
        let mut bench_only: BTreeMap<String, Vec<BenchScore>> = BTreeMap::new();
        for bench in benches {
            if rows.iter().any(|r| {
                r.model == bench.model
                    && bench
                        .agent
                        .as_ref()
                        .is_none_or(|a| Some(a) == r.agent.as_ref())
                    && bench
                        .provider
                        .as_ref()
                        .is_none_or(|p| Some(p) == r.provider.as_ref())
            }) {
                continue;
            }
            bench_only
                .entry(bench.model.clone())
                .or_default()
                .push(bench);
        }
        for (model, list) in bench_only {
            let mut row = Agg::new("", None, model.clone()).to_row(list, prices);
            row.id = eval_identity(None, None, &model);
            row.agent = None;
            row.identity_verified = false;
            row.price_configured = None;
            let key = canonical_model(&model, prices, None);
            row.price_key = Some(key.clone());
            row.user_score = prices
                .models
                .get(&key)
                .or_else(|| resolve_market_price(&model, prices, None))
                .and_then(|p| p.user_score.flatten());
            row.warnings = vec!["Model identity not verified".into()];
            details.insert(
                row.id.clone(),
                EvalDetail {
                    row: row.clone(),
                    reviews: vec![],
                    daily: vec![],
                },
            );
            rows.push(row);
        }
    }
    let max_out = rows
        .iter()
        .filter_map(|r| r.speed.out_tps)
        .fold(0.0, f64::max);
    let max_cost = rows.iter().filter_map(effective_cost).reduce(f64::max);
    for row in &mut rows {
        let cost = effective_cost(row)
            .zip(max_cost)
            .map(|(c, m)| if m == 0.0 { 1.0 } else { 1.0 - c / m });
        row.rank_score = rank_score(
            [
                row.review.avg_score.map(|s| s / 10.0),
                row.success_rate,
                row.speed
                    .out_tps
                    .filter(|_| max_out > 0.0)
                    .map(|s| s / max_out),
                cost,
            ],
            &prices.rank_weights,
        );
        row.provisional = finished.get(&row.id).copied().unwrap_or(0) < 3
            || row.review.scored < 1
            || !row.identity_verified;
    }
    let mut eligible: Vec<_> = rows
        .iter_mut()
        .filter(|r| !r.provisional && r.rank_score.is_some())
        .collect();
    eligible.sort_by(|a, b| {
        b.rank_score
            .unwrap()
            .total_cmp(&a.rank_score.unwrap())
            .then(a.id.cmp(&b.id))
    });
    for (i, row) in eligible.into_iter().enumerate() {
        row.rank = Some(i as u64 + 1);
    }
    rows.sort_by(|a, b| match (a.rank, b.rank) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        _ => b
            .rank_score
            .unwrap_or(-1.0)
            .total_cmp(&a.rank_score.unwrap_or(-1.0))
            .then(a.id.cmp(&b.id)),
    });
    for row in &rows {
        details.get_mut(&row.id).unwrap().row = row.clone();
    }
    let categories = inputs
        .reviews
        .iter()
        .filter_map(|r| r.category.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    (
        EvalResponse {
            rows,
            days,
            category: category.map(str::to_owned),
            categories,
            generated_at: now,
            rank_weights: prices.rank_weights.clone(),
        },
        details,
    )
}
pub fn compute_eval_from(
    inputs: &EvalInputs<'_>,
    prices: &ModelPrices,
    days: u64,
    category: Option<&str>,
    all: bool,
    now_ms: u64,
) -> EvalResponse {
    build_eval(inputs, prices, days, category, all, now_ms).0
}
pub fn compute_eval_detail_from(
    inputs: &EvalInputs<'_>,
    prices: &ModelPrices,
    agent: Option<&str>,
    provider: Option<&str>,
    model: &str,
    days: u64,
    category: Option<&str>,
    now_ms: u64,
) -> Option<EvalDetail> {
    let canonical = canonical_model(model, prices, agent);
    build_eval(inputs, prices, days, category, true, now_ms)
        .1
        .remove(&eval_identity(agent, provider, &canonical))
}

#[derive(Default)]
struct UsageAgg {
    tokens: EvalTokens,
    runs: BTreeSet<String>,
    market_sum: f64,
    priced_entries: u64,
    total_entries: u64,
    uncached_input: Option<u64>,
    incomplete_input_entries: u64,
}
impl UsageAgg {
    fn accumulate(&mut self, run_id: &str, tokens: &EvalTokens, market_usd: Option<f64>) {
        let uncached = match (tokens.input, tokens.cached) {
            (Some(0), None) => Some(0),
            (Some(i), Some(c)) if c <= i => Some(i - c),
            _ => None,
        };
        self.uncached_input = add_known(self.uncached_input, uncached);
        if uncached.is_none() {
            self.incomplete_input_entries += 1;
        }
        add_tokens(&mut self.tokens, tokens);
        self.runs.insert(run_id.into());
        self.total_entries += 1;
        if let Some(n) = market_usd {
            self.market_sum += n;
            self.priced_entries += 1;
        }
    }
    fn metrics(self) -> UsageReportMetrics {
        UsageReportMetrics {
            tokens: UsageReportTokens {
                input: self.tokens.input,
                cached: self.tokens.cached,
                output: self.tokens.output,
                total: self.tokens.total,
                uncached_input: self.uncached_input,
            },
            runs: self.runs.len() as u64,
            incomplete_input_entries: (self.incomplete_input_entries > 0)
                .then_some(self.incomplete_input_entries),
            cost: UsageReportCost {
                market_usd: (self.priced_entries > 0).then_some(self.market_sum),
                priced_entries: self.priced_entries,
                total_entries: self.total_entries,
            },
        }
    }
}
/// Work on local Gregorian date labels, not 24-hour timestamps, to preserve DST days.
fn previous_day(day: &str) -> String {
    let parts: Vec<u32> = day
        .split('-')
        .map(|s| s.parse().expect("local YYYY-MM-DD"))
        .collect();
    let (mut y, mut m, mut d) = (parts[0], parts[1], parts[2]);
    if d > 1 {
        d -= 1;
    } else {
        if m == 1 {
            y -= 1;
            m = 12;
        } else {
            m -= 1;
        }
        d = match m {
            4 | 6 | 9 | 11 => 30,
            2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
            2 => 28,
            _ => 31,
        };
    }
    format!("{y:04}-{m:02}-{d:02}")
}
pub fn compute_usage_report_from(
    inputs: &UsageReportInputs<'_>,
    prices: &ModelPrices,
    days: u64,
    now_ms: u64,
) -> Result<UsageReport, FleetError> {
    if !(1..=365).contains(&days) {
        return Err(FleetError::bad_request(
            "days must be an integer between 1 and 365",
        ));
    }
    let mut daily = BTreeMap::new();
    let mut day = local_day_from_ms(now_ms);
    for _ in 0..days {
        daily.insert(day.clone(), UsageAgg::default());
        day = previous_day(&day);
    }
    let mut totals = UsageAgg::default();
    let mut agents: BTreeMap<String, UsageAgg> = BTreeMap::new();
    let mut models: BTreeMap<String, (String, String, Option<String>, UsageAgg)> = BTreeMap::new();
    let mut add = |run_id: &str,
                   agent: &str,
                   model: &str,
                   provider: Option<&str>,
                   day: &str,
                   tokens: EvalTokens| {
        let Some(d) = daily.get_mut(day) else {
            return;
        };
        let market = estimate_market_cost(&tokens, model, prices, Some(agent));
        let model = canonical_model(model, prices, Some(agent));
        let a = agents.entry(agent.into()).or_default();
        let group = models
            .entry(eval_identity(Some(agent), provider, &model))
            .or_insert_with(|| {
                (
                    agent.into(),
                    model,
                    provider.map(str::to_owned),
                    UsageAgg::default(),
                )
            });
        for agg in [&mut totals, d, a, &mut group.3] {
            agg.accumulate(run_id, &tokens, market);
        }
    };
    let mut usage_runs = BTreeSet::new();
    for row in inputs.usage {
        usage_runs.insert(row.run_id.as_str());
        add(
            &row.run_id,
            &row.agent,
            &row.model,
            row.provider.as_deref(),
            &row.day,
            tokens_of(row.input_tokens, row.cached_input_tokens, row.output_tokens),
        );
    }
    for run in inputs.runs {
        if usage_runs.contains(run.id.as_str()) {
            continue;
        }
        let Some(ts) = run.ended_at.or(run.started_at).filter(|ts| *ts <= now_ms) else {
            continue;
        };
        add(
            &run.id,
            &run.agent,
            run.model.as_deref().unwrap_or("unknown"),
            None,
            &local_day_from_ms(ts),
            tokens_of(run.input_tokens, None, run.output_tokens),
        );
    }
    Ok(UsageReport {
        days,
        generated_at: now_ms,
        totals: totals.metrics(),
        by_agent: agents
            .into_iter()
            .map(|(agent, a)| UsageReportAgentRow {
                agent,
                metrics: a.metrics(),
            })
            .collect(),
        by_model: models
            .into_values()
            .map(|(agent, model, provider, a)| UsageReportModelRow {
                agent,
                model,
                provider,
                metrics: a.metrics(),
            })
            .collect(),
        daily: daily
            .into_iter()
            .map(|(day, a)| UsageReportDailyRow {
                day,
                metrics: a.metrics(),
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::prices::{empty_prices, validate_model_prices};
    use serde_json::{Value, json};
    const NOW: u64 = 1_700_000_000_000;
    fn run(id: &str, agent: &str, model: Option<&str>) -> Run {
        serde_json::from_value(json!({"id":id,"attempt":1,"taskId":format!("t-{id}"),"agent":agent,"model":model,
            "status":"done","startedAt":NOW-2000,"endedAt":NOW,"durationMs":2000,"inputTokens":0,"outputTokens":0,"costUsd":0})).unwrap()
    }
    fn usage(
        run: &Run,
        model: &str,
        provider: Option<&str>,
        input: Option<u64>,
        cached: Option<u64>,
        output: Option<u64>,
    ) -> RunModelUsage {
        serde_json::from_value(json!({"runId":run.id,"taskId":run.task_id,"agent":run.agent,"model":model,"provider":provider,
            "day":local_day_from_ms(NOW),"inputTokens":input,"cachedInputTokens":cached,"outputTokens":output,"tokenSource":"reported"})).unwrap()
    }
    fn fixture() -> Value {
        serde_json::from_str(include_str!(
            "../../../../../test/fixtures/renew/contract-v2.json"
        ))
        .unwrap()
    }
    // Match the existing contract normalizer: durations and local date labels are volatile.
    fn normalize(value: &mut Value) {
        match value {
            Value::Array(a) => {
                for v in a {
                    normalize(v);
                }
            }
            Value::Object(o) => {
                for (k, v) in o {
                    match k.as_str() {
                        "day" => *v = json!("2026-11-10"),
                        "avgDurationMs" if !v.is_null() => *v = json!(100),
                        _ => normalize(v),
                    }
                }
            }
            _ => {}
        }
    }
    fn assert_json_close(actual: &Value, expected: &Value) {
        match (actual, expected) {
            (Value::Number(a), Value::Number(b)) => {
                let (a, b) = (a.as_f64().unwrap(), b.as_f64().unwrap());
                assert!((a - b).abs() <= 1e-12 * b.abs().max(1.0), "{a} != {b}");
            }
            (Value::Array(a), Value::Array(b)) => {
                assert_eq!(a.len(), b.len());
                for (a, b) in a.iter().zip(b) {
                    assert_json_close(a, b);
                }
            }
            (Value::Object(a), Value::Object(b)) => {
                assert_eq!(a.keys().collect::<Vec<_>>(), b.keys().collect::<Vec<_>>());
                for (k, b) in b {
                    assert_json_close(&a[k], b);
                }
            }
            _ => assert_eq!(actual, expected),
        }
    }
    #[test]
    fn contract_v2_eval_detail_and_usage_every_field() {
        let f = fixture();
        let contract = &f["evalReviewBenchPrices"];
        let prices = validate_model_prices(&contract["getPrices"]["body"]).unwrap();
        let mut runs: Vec<_> = (0..6)
            .map(|i| run(&format!("fake-{i}"), "fake", None))
            .collect();
        let mut agy = run("agy", "agy", None);
        agy.input_tokens = None;
        agy.output_tokens = None;
        runs.push(agy);
        let mut rows = vec![];
        for (i, r) in runs[..6].iter().enumerate() {
            let tokens = if i < 3 { Some(0) } else { None };
            rows.push(usage(r, "unknown", None, tokens, None, tokens));
        }
        rows.push(usage(
            &runs[0],
            "m-priced",
            Some("p-test"),
            Some(1000),
            Some(200),
            Some(500),
        ));
        rows.push(usage(
            &runs[1],
            "m-unpriced",
            Some("p-test"),
            Some(100),
            Some(0),
            Some(50),
        ));
        let mut reviews: Vec<TaskReview> =
            serde_json::from_value(contract["evalDetail"]["body"]["reviews"].clone()).unwrap();
        reviews[0].run_id = runs[0].id.clone();
        let benches: Vec<BenchScore> =
            serde_json::from_value(contract["benchList"]["body"].clone()).unwrap();
        let inputs = EvalInputs {
            runs: &runs,
            usage: &rows,
            reviews: &reviews,
            benches: &benches,
            events: &[],
        };
        let mut actual =
            serde_json::to_value(compute_eval_from(&inputs, &prices, 30, None, false, NOW))
                .unwrap();
        normalize(&mut actual);
        assert_json_close(&actual, &contract["evalSummary"]["body"]);
        let mut detail = serde_json::to_value(
            compute_eval_detail_from(
                &inputs,
                &prices,
                Some("fake"),
                Some("p-test"),
                "m-priced",
                30,
                None,
                NOW,
            )
            .unwrap(),
        )
        .unwrap();
        // Preserve the fixture's review identifiers while linking it to our local input run.
        detail["reviews"][0]["runId"] =
            contract["evalDetail"]["body"]["reviews"][0]["runId"].clone();
        normalize(&mut detail);
        assert_json_close(&detail, &contract["evalDetail"]["body"]);
        let mut report = serde_json::to_value(
            compute_usage_report_from(
                &UsageReportInputs {
                    runs: &runs,
                    usage: &rows,
                },
                &prices,
                30,
                NOW,
            )
            .unwrap(),
        )
        .unwrap();
        normalize(&mut report);
        assert_json_close(&report, &contract["usageReport"]["body"]);
    }
    #[test]
    fn pricing_alias_equivalence_cache_and_real_zero() {
        let prices = validate_model_prices(&json!({"currency":"USD","credits":{},"models":{
            "api":{"input":2,"cachedInput":1,"output":4,"aliases":["codex:unknown"]},
            "free":{"input":0,"cachedInput":0,"output":0,"billing":"free","equivalentOf":"api","aliases":["route/free"]},
            "included":{"input":3,"cachedInput":1,"output":5,"billing":"included"},
            "zero":{"input":0,"cachedInput":0,"output":0},
            "same":{"input":2,"cachedInput":2,"output":4}
        }})).unwrap();
        assert_eq!(canonical_model("unknown", &prices, Some("codex")), "api");
        assert_eq!(canonical_model("unknown", &prices, Some("dsh")), "unknown");
        let tokens = tokens_of(Some(1_000_000), Some(500_000), Some(100_000));
        assert_eq!(
            estimate_market_cost(&tokens, "route/free", &prices, None),
            Some(1.9)
        );
        assert_eq!(estimate_cost(&tokens, prices.models.get("free")), Some(0.0));
        assert_eq!(
            estimate_market_cost(&tokens, "included", &prices, None),
            Some(2.5)
        );
        assert_eq!(
            estimate_market_cost(&tokens, "zero", &prices, None),
            Some(0.0)
        );
        let missing_cache = tokens_of(Some(1_000_000), None, Some(100_000));
        assert_eq!(
            estimate_market_cost(&missing_cache, "api", &prices, None),
            None
        );
        assert_eq!(
            estimate_market_cost(&missing_cache, "same", &prices, None),
            Some(2.4)
        );
        assert_eq!(
            estimate_market_cost(&tokens_of(Some(0), None, Some(0)), "api", &prices, None),
            Some(0.0)
        );
        assert_eq!(
            estimate_market_cost(&tokens_of(Some(1), Some(2), Some(0)), "api", &prices, None),
            None
        );
        assert_eq!(
            estimate_market_cost(&EvalTokens::default(), "free", &prices, None),
            None
        );
    }
    #[test]
    fn speed_median_and_redistributed_rank_weights() {
        assert_eq!(
            tokens_per_second(Some(100), Some(50), Some(4999)).out_tps,
            None
        );
        assert_eq!(
            tokens_per_second(Some(100), Some(50), Some(5000)).total_tps,
            Some(30.0)
        );
        assert_eq!(
            tokens_per_second(None, Some(0), Some(5000)).out_tps,
            Some(0.0)
        );
        assert_eq!(
            median(&[-1.0, f64::NAN, 4.0, 2.0, f64::INFINITY]),
            Some(3.0)
        );
        assert_eq!(median(&[]), None);
        assert_eq!(
            rank_score([None, None, None, None], &RankWeights::default()),
            None
        );
        assert_eq!(
            rank_score([Some(2.0), None, None, None], &RankWeights::default()),
            Some(10.0)
        );
    }
    #[test]
    fn qoder_needs_reported_events_and_ranks_only_eligible_rows() {
        let prices = empty_prices();
        let mut runs = vec![];
        let mut rows = vec![];
        let mut reviews = vec![];
        for agent in ["codex", "qodercli", "opencode"] {
            for i in 0..3 {
                let mut r = run(&format!("{agent}-{i}"), agent, Some("concrete"));
                r.duration_ms = Some(5000);
                rows.push(usage(&r, "concrete", None, Some(100), Some(0), Some(50)));
                if i == 0 {
                    reviews.push(
                        serde_json::from_value::<TaskReview>(
                            json!({"id":agent,"runId":r.id,"taskId":r.task_id,"agent":agent,
                    "model":null,"score":8,"defects":0,"verdict":"pass","category":"ui"}),
                        )
                        .unwrap(),
                    );
                }
                runs.push(r);
            }
        }
        rows.iter_mut()
            .filter(|r| r.agent == "opencode")
            .for_each(|r| r.token_source = "measured".into());
        let inputs = EvalInputs {
            runs: &runs,
            usage: &rows,
            reviews: &reviews,
            ..Default::default()
        };
        let response = compute_eval_from(&inputs, &prices, 30, None, false, NOW);
        let codex = response
            .rows
            .iter()
            .find(|r| r.agent.as_deref() == Some("codex"))
            .unwrap();
        assert_eq!(codex.rank, Some(1));
        assert!(!codex.provisional);
        assert_eq!(codex.speed.out_tps, Some(10.0));
        assert!(
            response
                .rows
                .iter()
                .filter(|r| r.agent.as_deref() != Some("codex"))
                .all(|r| r.provisional && r.rank.is_none())
        );
        let events: Vec<_> = runs
            .iter()
            .filter(|r| r.agent == "qodercli")
            .map(|r| StoredEvent {
                run_id: r.id.clone(),
                seq: 1,
                ts: NOW,
                event: json!({"kind":"model","source":"reported","model":"concrete"}),
            })
            .collect();
        let verified = EvalInputs {
            events: &events,
            ..inputs
        };
        assert!(
            !compute_eval_from(&verified, &prices, 30, None, false, NOW)
                .rows
                .iter()
                .find(|r| r.agent.as_deref() == Some("qodercli"))
                .unwrap()
                .provisional
        );
        let mut conflicting = events.clone();
        conflicting.push(StoredEvent {
            run_id: "qodercli-0".into(),
            seq: 2,
            ts: NOW,
            event: json!({"kind":"model","source":"reported","model":"fallback"}),
        });
        let unverified = EvalInputs {
            events: &conflicting,
            ..verified
        };
        assert!(
            !compute_eval_from(&unverified, &prices, 30, None, false, NOW)
                .rows
                .iter()
                .find(|r| r.agent.as_deref() == Some("qodercli"))
                .unwrap()
                .identity_verified
        );
    }
    #[test]
    fn usage_prices_entries_before_aggregation_and_blocks_out_of_range_fallback() {
        let prices = validate_model_prices(&json!({"currency":"USD","credits":{},"models":{"api":{"input":2,"cachedInput":1,"output":4}}})).unwrap();
        let r = run("one", "codex", Some("api"));
        let mut missing = usage(&r, "api", None, Some(100), None, Some(50));
        let known = usage(&r, "api", None, Some(100), Some(50), Some(50));
        let rows = [missing.clone(), known];
        let report = compute_usage_report_from(
            &UsageReportInputs {
                runs: std::slice::from_ref(&r),
                usage: &rows,
            },
            &prices,
            1,
            NOW,
        )
        .unwrap();
        assert_eq!(report.totals.cost.priced_entries, 1);
        assert_eq!(report.totals.cost.total_entries, 2);
        assert_eq!(report.totals.tokens.uncached_input, Some(50));
        assert_eq!(report.totals.incomplete_input_entries, Some(1));
        missing.day = "2000-01-01".into();
        let report = compute_usage_report_from(
            &UsageReportInputs {
                runs: &[r],
                usage: &[missing],
            },
            &prices,
            1,
            NOW,
        )
        .unwrap();
        assert_eq!(report.totals.runs, 0);
        assert_eq!(report.totals.cost.market_usd, None);
        assert!(compute_usage_report_from(&UsageReportInputs::default(), &prices, 0, NOW).is_err());
        assert_eq!(previous_day("2024-03-01"), "2024-02-29");
        assert_eq!(previous_day("2100-03-01"), "2100-02-28");
        assert_eq!(previous_day("2026-01-01"), "2025-12-31");
    }
}
