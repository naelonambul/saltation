use crate::shared::{clock::Clock, db::Db};
pub use bank_service::app::{IngressAuth, ServiceState, metrics_router};
#[derive(Clone)]
pub struct AppState {
    pub ingress: IngressAuth,
    pub db: Db,
    pub clock: Clock,
    pub limits: crate::shared::limits::Limits,
    pub core_client: Option<crate::core_rpc::CoreClient>,
    pub core_rpc_token: Option<String>,
    /// Daily KST midnight settlement maintenance window length in minutes (spec F-27a; 0 disables).
    pub maintenance_minutes: u32,
}

impl AppState {
    pub fn service_state(self) -> ServiceState {
        let core: std::sync::Arc<dyn bank_common::core_rpc::CoreOps> = match self.core_client {
            Some(client) => std::sync::Arc::new(client),
            None => std::sync::Arc::new(bank_core::LocalCoreOps::new(
                self.db.clone(),
                self.clock.clone(),
            )),
        };
        ServiceState {
            ingress: self.ingress,
            db: self.db.into(),
            clock: self.clock,
            limits: self.limits,
            core,
            maintenance_minutes: self.maintenance_minutes,
        }
    }
}
pub fn service_router(state: AppState) -> axum::Router {
    bank_service::app::service_router(state.service_state())
}
