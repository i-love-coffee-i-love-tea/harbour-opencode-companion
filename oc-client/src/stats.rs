//! Typed views of `GET /api/experimental/session/stats`.

use serde::{Deserialize, Serialize};

use crate::types::ModelRef;

#[derive(Debug, Deserialize, Serialize)]
pub struct Stats {
    pub sessions: u64,
    pub subagents: u64,
    pub prompts: u64,
    pub steps: u64,
    pub tokens: serde_json::Value,
    pub cost: f64,
    pub tools: serde_json::Value,
    #[serde(rename = "activeDays")]
    pub active_days: u64,
    pub streak: u64,
    pub activity: Vec<StatsActivity>,
    pub models: Vec<StatsModel>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct StatsActivity {
    pub date: String,
    pub steps: u64,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct StatsModel {
    pub model: ModelRef,
    pub steps: u64,
    pub tokens: serde_json::Value,
    pub cost: f64,
}
