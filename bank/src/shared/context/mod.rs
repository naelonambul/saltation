pub use bank_service::shared::context::*;
pub async fn operation(
    axum::extract::State(state): axum::extract::State<crate::app::AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    bank_service::shared::context::operation(axum::extract::State(state.service_state()), req, next)
        .await
}
