//! The first renewal contract slice. The Node wire format remains the reference.
use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, Deserialize)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub agent: String,
    pub status: String,
}

#[derive(Deserialize)]
pub struct RunRef {
    pub id: String,
    pub attempt: u64,
}

#[derive(Deserialize)]
pub struct EventEnvelope {
    pub event: Value,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference() -> Value {
        serde_json::from_str(include_str!("../../test/fixtures/renew/contract-v1.json")).unwrap()
    }

    fn reference_v2() -> Value {
        serde_json::from_str(include_str!("../../test/fixtures/renew/contract-v2.json")).unwrap()
    }

    #[test]
    fn reads_node_jobs_before_and_after_merge_and_failure() {
        let data = reference();
        for (entry, expected) in [(&data["success"]["body"][0], "review"), (&data["merged"]["body"], "merged"), (&data["failedResult"]["body"], "failed")] {
            let task: Task = serde_json::from_value(entry["task"].clone()).unwrap();
            assert_eq!(task.status, expected);
            assert_eq!(task.agent, "fake");
        }
        let merged: Task = serde_json::from_value(data["merged"]["body"]["task"].clone()).unwrap();
        assert_eq!(merged.title, "Renew · kiểm chứng");
        assert_eq!(data["merged"]["body"]["files"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn reads_attempts_and_usage_without_losing_zero_or_null() {
        let data = reference();
        for (entry, attempt) in [(&data["success"]["body"][0]["run"], 1), (&data["retry"]["body"], 2), (&data["continued"]["body"], 3)] {
            let run: RunRef = serde_json::from_value(entry.clone()).unwrap();
            assert_eq!(run.attempt, attempt);
            assert!(!run.id.is_empty());
        }
        let events: Vec<EventEnvelope> = serde_json::from_value(data["events"]["body"].clone()).unwrap();
        let usage = events.iter().find(|row| row.event["kind"] == "usage").unwrap();
        assert_eq!(usage.event["inputTokens"], 0);
        assert_eq!(usage.event["outputTokens"], 0);
        assert_eq!(usage.event["costUsd"], 0);
        assert!(data["success"]["body"][0]["run"]["model"].is_null());
        assert!(data["failedResult"]["body"]["run"]["inputTokens"].is_null());
    }

    #[test]
    fn reads_contract_v2_statuses_and_preserves_null_vs_zero() {
        let data = reference_v2();
        assert_eq!(data["formatVersion"], 2);

        // Stop + Takeover lifecycle statuses (`lifecycleAndTakeover`).
        let lifecycle = &data["lifecycleAndTakeover"];
        assert_eq!(lifecycle["stoppedStatus"], 204);
        assert_eq!(lifecycle["afterStopTaskStatus"], "interrupted");
        assert_eq!(lifecycle["afterStopRunStatus"], "interrupted");
        assert_eq!(lifecycle["tookStatus"], 204);
        assert_eq!(lifecycle["ptyReadySeen"], true);
        assert_eq!(lifecycle["ptyEchoSeen"], true);
        assert_eq!(lifecycle["doneStatus"], 204);
        assert_eq!(lifecycle["afterDoneTaskStatus"], "review");
        assert_eq!(lifecycle["afterDoneRunStatus"], "done");
        assert_eq!(lifecycle["discardStatus"], 204);
        assert_eq!(lifecycle["afterDiscardTaskStatus"], "discarded");
        assert_eq!(lifecycle["deniedPtyClose"]["code"], 1008);

        for (task_id, status_value) in [
            (lifecycle["takeTaskId"].as_str().unwrap(), &lifecycle["afterStopTaskStatus"]),
            (lifecycle["takeTaskId"].as_str().unwrap(), &lifecycle["afterDoneTaskStatus"]),
            (lifecycle["takeTaskId"].as_str().unwrap(), &lifecycle["afterDiscardTaskStatus"]),
        ] {
            let task: Task = serde_json::from_value(serde_json::json!({
                "id": task_id,
                "title": "Hang takeover",
                "agent": "fake",
                "status": status_value,
            }))
            .unwrap();
            assert_eq!(task.status, status_value.as_str().unwrap());
        }

        // Recovery branch (`recovery`).
        let recovery = &data["recovery"];
        assert_eq!(recovery["recoveredOrphanTaskStatus"], "interrupted");
        assert_eq!(recovery["recoveredOrphanRunCount"], 1);
        assert_eq!(recovery["recoveredOrphanLatestRunStatus"], "interrupted");
        assert_eq!(recovery["preservedCrashLogPresent"], true);
        assert_eq!(recovery["queuedAfterRecoverStatus"], "review");

        let orphan_task: Task = serde_json::from_value(serde_json::json!({
            "id": "t-orphan",
            "title": "Crash orphan",
            "agent": "fake",
            "status": recovery["recoveredOrphanTaskStatus"],
        }))
        .unwrap();
        assert_eq!(orphan_task.status, "interrupted");

        let queued_task: Task = serde_json::from_value(serde_json::json!({
            "id": "t-queued",
            "title": "Queued behind crash",
            "agent": "fake",
            "status": recovery["queuedAfterRecoverStatus"],
        }))
        .unwrap();
        assert_eq!(queued_task.status, "review");

        let orphan_run: RunRef = serde_json::from_value(serde_json::json!({
            "id": "r-orphan",
            "attempt": recovery["recoveredOrphanRunCount"],
        }))
        .unwrap();
        assert_eq!(orphan_run.attempt, 1);

        let zero_run: RunRef = serde_json::from_value(serde_json::json!({
            "id": "r-zero",
            "attempt": 0,
        }))
        .unwrap();
        assert_eq!(zero_run.attempt, 0);

        // AGY commandPolicy branch (`commandPermissions`).
        let perms = &data["commandPermissions"];
        assert_eq!(perms["agyAsk"]["rules"], serde_json::json!(["read_file(C:/main repo)"]));
        assert_eq!(
            perms["agyCheckOnly"]["rules"],
            serde_json::json!(["command(npx tsc --noEmit)", "command(npx vitest run)"])
        );
        assert_eq!(perms["agyAuto"]["rules"], serde_json::json!(["command(*)"]));
        assert_eq!(perms["badPolicy"]["status"], 400);
        assert_eq!(perms["badAllowed"]["status"], 400);
        assert_eq!(perms["acceptedRun"]["taskId"], "t-1");
        assert_eq!(perms["acceptedRun"]["commandPolicy"], "check-only");
        assert_eq!(perms["acceptedRun"]["allowedCommands"], serde_json::json!(["node -v"]));
        assert!(
            perms["agySeenArgs"][0]
                .as_array()
                .unwrap()
                .iter()
                .any(|arg| arg == "accept-edits")
        );

        let agy_task: Task = serde_json::from_value(serde_json::json!({
            "id": perms["acceptedRun"]["taskId"],
            "title": "Policy agy",
            "agent": "agy",
            "status": "review",
        }))
        .unwrap();
        assert_eq!(agy_task.id, "t-1");
        assert_eq!(agy_task.agent, "agy");

        let branch_events: Vec<EventEnvelope> = serde_json::from_value(serde_json::json!([
            { "event": { "kind": "status", "status": lifecycle["afterStopRunStatus"] } },
            { "event": { "kind": "status", "status": lifecycle["afterDoneRunStatus"] } },
            { "event": { "kind": "status", "status": recovery["recoveredOrphanLatestRunStatus"] } },
            { "event": { "kind": "message", "text": "preserved crash log line" } },
            { "event": { "kind": "tool", "name": "command_permissions", "detail": "AGY check-only: command(node -v) (session only)" } },
            { "event": { "kind": "usage", "inputTokens": 0, "cachedInputTokens": null, "outputTokens": 0, "costUsd": 0 } }
        ]))
        .unwrap();
        assert_eq!(branch_events[0].event["status"], "interrupted");
        assert_eq!(branch_events[1].event["status"], "done");
        assert_eq!(branch_events[2].event["status"], "interrupted");
        assert_eq!(branch_events[4].event["name"], "command_permissions");
        assert_eq!(branch_events[5].event["inputTokens"], 0);
        assert!(!branch_events[5].event["inputTokens"].is_null());
        assert!(branch_events[5].event["cachedInputTokens"].is_null());
        assert_eq!(branch_events[5].event["costUsd"], 0);
        assert!(!branch_events[5].event["costUsd"].is_null());

        // Preserve `null` distinct from `0` in `evalReviewBenchPrices` & v2 sections.
        let eval_branch = &data["evalReviewBenchPrices"];
        let free_model = &eval_branch["putPrices"]["body"]["models"]["m-free"];
        assert_eq!(free_model["input"], 0);
        assert!(!free_model["input"].is_null());
        assert_eq!(free_model["cachedInput"], 0);
        assert_eq!(free_model["output"], 0);

        let rows = eval_branch["evalSummary"]["body"]["rows"].as_array().unwrap();
        let agy_unknown = rows.iter().find(|row| row["id"] == "[\"agy\",null,\"unknown\"]").unwrap();
        assert!(agy_unknown["provider"].is_null());
        assert!(agy_unknown["tokens"]["input"].is_null());
        assert!(agy_unknown["tokens"]["output"].is_null());
        assert!(agy_unknown["speed"]["outTps"].is_null());
        assert_eq!(agy_unknown["speed"]["samples"], 0);
        assert!(!agy_unknown["speed"]["samples"].is_null());
        assert!(agy_unknown["review"]["avgScore"].is_null());
        assert_eq!(agy_unknown["review"]["count"], 0);
        assert_eq!(agy_unknown["review"]["defects"], 0);
        assert!(agy_unknown["cost"]["usd"].is_null());
        assert_eq!(agy_unknown["cost"]["coverage"], 0);
        assert!(agy_unknown["rank"].is_null());

        let fake_unknown = rows.iter().find(|row| row["id"] == "[\"fake\",null,\"unknown\"]").unwrap();
        assert_eq!(fake_unknown["tokens"]["input"], 0);
        assert!(!fake_unknown["tokens"]["input"].is_null());
        assert!(fake_unknown["tokens"]["cached"].is_null());
        assert_eq!(fake_unknown["tokens"]["output"], 0);
        assert_eq!(fake_unknown["tokens"]["total"], 0);

        let by_agent = eval_branch["usageReport"]["body"]["byAgent"].as_array().unwrap();
        let by_agy = by_agent.iter().find(|row| row["agent"] == "agy").unwrap();
        assert!(by_agy["tokens"]["input"].is_null());
        assert!(by_agy["cost"]["marketUsd"].is_null());
        assert_eq!(by_agy["cost"]["pricedEntries"], 0);
        assert!(!by_agy["cost"]["pricedEntries"].is_null());

        let by_model = eval_branch["usageReport"]["body"]["byModel"].as_array().unwrap();
        let m_unpriced = by_model.iter().find(|row| row["model"] == "m-unpriced").unwrap();
        assert_eq!(m_unpriced["tokens"]["cached"], 0);
        assert!(!m_unpriced["tokens"]["cached"].is_null());
        assert!(m_unpriced["cost"]["marketUsd"].is_null());

        assert!(data["terminalSessions"]["created"]["body"]["taskId"].is_null());
        let repair_counts = &data["dbMaintenance"]["dbRepair"]["rowCounts"];
        assert_eq!(repair_counts["bench_scores"], 0);
        assert!(!repair_counts["bench_scores"].is_null());
    }
}
