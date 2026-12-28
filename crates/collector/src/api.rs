//! Axum HTTP surface: sample ingest, usage query, health check, bearer auth.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::header::AUTHORIZATION;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::query::{RangeQuery, UsageResponse};
use crate::Collector;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IngestResponse {
    pub status: String,
}

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, message)
    }

    fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }

    fn internal(error: impl std::fmt::Display) -> Self {
        eprintln!("collector: internal error: {error:#}");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = Json(json!({ "error": self.message }));
        (self.status, body).into_response()
    }
}

fn authorize(collector: &Collector, headers: &HeaderMap) -> Result<(), ApiError> {
    let Some(expected_token) = collector.token() else {
        return Ok(());
    };
    let expected = format!("Bearer {expected_token}");
    match headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
    {
        Some(actual) if actual == expected => Ok(()),
        _ => Err(ApiError::unauthorized("missing or invalid bearer token")),
    }
}

async fn healthz() -> Json<serde_json::Value> {
    Json(json!({ "status": "ok" }))
}

async fn post_samples(
    State(collector): State<Collector>,
    headers: HeaderMap,
    payload: Result<Json<meter_core::Sample>, JsonRejection>,
) -> Result<Json<IngestResponse>, ApiError> {
    authorize(&collector, &headers)?;
    let Json(sample) = payload.map_err(|rejection| ApiError::bad_request(rejection.body_text()))?;
    let outcome = collector.ingest(&sample).map_err(ApiError::internal)?;
    Ok(Json(IngestResponse {
        status: outcome.status.as_str().to_owned(),
    }))
}

async fn get_usage(
    State(collector): State<Collector>,
    headers: HeaderMap,
    Path(machine_id): Path<String>,
    Query(range): Query<RangeQuery>,
) -> Result<Json<UsageResponse>, ApiError> {
    authorize(&collector, &headers)?;
    match collector.usage(&machine_id, range.from, range.to) {
        Ok(Some(usage)) => Ok(Json(usage)),
        Ok(None) => Err(ApiError::not_found(format!("unknown machine {machine_id}"))),
        Err(error) => Err(ApiError::internal(error)),
    }
}

pub fn router(collector: Collector) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/samples", post(post_samples))
        .route("/machines/:id/usage", get(get_usage))
        .with_state(collector)
}
