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

    #[test]
    fn reads_node_jobs_before_and_after_merge_and_failure() {
        let data = reference();
        for (entry, expected) in [(&data["success"]["body"][0], "review"), (&data["merged"]["body"], "merged"), (&data["failedResult"]["body"], "review")] {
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
}
