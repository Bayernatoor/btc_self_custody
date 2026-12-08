//! Unified error type for the stats module.
//!
//! Internal failures (RPC, database, HTTP, config, IO) are mapped to HTTP 500
//! with a generic JSON error body. Internal details (IP addresses, file paths,
//! SQL errors) are logged server-side but never exposed to clients. This
//! prevents information leakage while still providing useful debug information
//! in server logs.
//!
//! [`StatsError::BadRequest`] is the exception, and deliberately so: a caller
//! asking for something out of range has not caused a server fault. Reporting
//! it as 500 misattributes the failure, logs it at `error!` where it drowns
//! real faults, and tells the caller nothing about how to fix the request. Its
//! message is echoed back, so only put caller-facing text in it.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

/// Format a `reqwest::Error` with timeout/connect classification and its full
/// `Error::source()` chain so logs show why an upstream RPC failed (e.g. timeout
/// vs connection reset vs closed keep-alive socket) instead of reqwest's bare
/// `"error sending request for url (...)"`.
fn format_http_error(err: &reqwest::Error) -> String {
    use std::error::Error as _;
    use std::fmt::Write as _;

    let mut out = err.to_string();
    let mut tags = Vec::new();
    if err.is_timeout() {
        tags.push("timeout");
    }
    if err.is_connect() {
        tags.push("connect");
    }
    if err.is_body() {
        tags.push("body");
    }
    if err.is_decode() {
        tags.push("decode");
    }
    if !tags.is_empty() {
        let _ = write!(out, " [{}]", tags.join(","));
    }
    let mut src = err.source();
    while let Some(s) = src {
        let _ = write!(out, " (caused by: {s})");
        src = s.source();
    }
    out
}

/// Unified error enum covering all failure modes in the stats module.
/// Implements `IntoResponse` so it can be returned directly from Axum handlers.
#[derive(Debug, thiserror::Error)]
#[allow(dead_code)]
pub enum StatsError {
    /// Bitcoin Core JSON-RPC call failed or returned an error.
    #[error("Bitcoin RPC error: {0}")]
    Rpc(String),

    #[error("mempool checkpoint exceeds the observer capacity")]
    CheckpointCapacity,

    /// SQLite query or connection error.
    #[error("Database error: {0}")]
    Db(#[from] rusqlite::Error),

    /// External HTTP request failed (e.g. price API or Bitcoin Core RPC).
    #[error("HTTP client error: {}", format_http_error(.0))]
    Http(#[from] reqwest::Error),

    /// Missing or invalid configuration.
    #[error("Configuration error: {0}")]
    Config(String),

    /// Filesystem or other IO error.
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    /// The request itself was invalid: an out-of-range span, a reversed
    /// interval. Maps to 400 and echoes the message, so keep it caller-facing
    /// and free of internal detail.
    #[error("{0}")]
    BadRequest(String),

    /// The request was well-formed but the thing asked for does not exist.
    /// Maps to 404 and echoes the message, same constraint as `BadRequest`.
    #[error("{0}")]
    NotFound(String),

    /// Access to an operator-only endpoint was rejected (e.g. non-loopback
    /// request to `/api/stats/cache-stats`). Maps to 403.
    #[error("{0}")]
    Forbidden(String),
}

impl IntoResponse for StatsError {
    fn into_response(self) -> Response {
        if let Self::Forbidden(message) = &self {
            tracing::warn!("Forbidden request: {message}");
            return (
                StatusCode::FORBIDDEN,
                axum::Json(json!({ "error": message })),
            )
                .into_response();
        }
        if let Self::NotFound(message) = &self {
            tracing::debug!("Not found: {message}");
            return (
                StatusCode::NOT_FOUND,
                axum::Json(json!({ "error": message })),
            )
                .into_response();
        }
        if let Self::BadRequest(message) = &self {
            // Caller's fault, so `warn` rather than `error`: these are
            // expected traffic and must not bury genuine faults in the log.
            tracing::warn!("Rejected request: {message}");
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(json!({ "error": message })),
            )
                .into_response();
        }
        tracing::error!("{self}");
        // Return generic message to avoid leaking internal details (IPs, paths, SQL errors)
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(json!({ "error": "Internal server error" })),
        )
            .into_response()
    }
}
