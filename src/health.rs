use axum::{Json, Router, http::StatusCode, routing::get};
use serde::Serialize;

#[derive(Serialize)]
struct Health {
    status: &'static str,
    milestone: &'static str,
    trading_mode: &'static str,
    orders_enabled: bool,
    ai_paid_fallback: bool,
}

fn health(status: &'static str) -> Health {
    Health {
        status,
        milestone: "M1",
        trading_mode: "paper",
        orders_enabled: false,
        ai_paid_fallback: false,
    }
}

pub fn router() -> Router {
    Router::new()
        .route("/healthz", get(|| async { Json(health("alive")) }))
        .route(
            "/readyz",
            get(|| async { (StatusCode::SERVICE_UNAVAILABLE, Json(health("not_ready"))) }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    #[tokio::test]
    async fn liveness_and_readiness_are_distinct() {
        for (uri, expected) in [
            ("/healthz", StatusCode::OK),
            ("/readyz", StatusCode::SERVICE_UNAVAILABLE),
            ("/orders", StatusCode::NOT_FOUND),
        ] {
            let response = router()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), expected);
        }
    }
}
