use crate::app::AppState;
pub use bank_core::core_rpc::*;
pub use bank_service::core_rpc::{CoreClient, CoreMovementRpcError};
impl axum::extract::FromRef<AppState> for CoreState {
    fn from_ref(s: &AppState) -> Self {
        Self {
            db: s.db.clone(),
            clock: s.clock.clone(),
            core_rpc_token: s.core_rpc_token.clone(),
        }
    }
}
pub fn router() -> axum::Router<AppState> {
    bank_core::core_rpc::router()
}
