use crate::AppState;
use axum::extract::{Query, State};
use axum::Json;
use chrono::{Duration, Utc};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
pub struct SinceQuery {
    pub since_minutes: Option<i64>,
    pub limit: Option<i64>,
}

fn since_from(q: &SinceQuery) -> chrono::DateTime<Utc> {
    Utc::now() - Duration::minutes(q.since_minutes.unwrap_or(60))
}

pub async fn period_total(State(s): State<AppState>, Query(q): Query<SinceQuery>) -> Json<Value> {
    let total = s.audit.period_total(since_from(&q)).await.unwrap_or(0);
    Json(json!({ "total_cents": total }))
}

pub async fn per_agent(State(s): State<AppState>, Query(q): Query<SinceQuery>) -> Json<Value> {
    let limit = q.limit.unwrap_or(50);
    let rows = s.audit.per_agent(since_from(&q), limit).await.unwrap_or_default();
    Json(json!({ "rows": rows }))
}

pub async fn recent_non_allowed(State(s): State<AppState>, Query(q): Query<SinceQuery>) -> Json<Value> {
    let limit = q.limit.unwrap_or(200);
    let rows = s.audit.recent_non_allowed(since_from(&q), limit).await.unwrap_or_default();
    Json(json!({ "rows": rows }))
}
