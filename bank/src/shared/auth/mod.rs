use crate::app::{AppState, ServiceState};
use bank_common::shared::{
    context::RequestContext,
    db::{Db, DbError, Session},
};
pub use bank_service::shared::auth::*;
use chrono::{DateTime, FixedOffset};
impl AuthState for AppState {
    fn auth_db(&self) -> &Db {
        &self.db
    }
    fn expire_presented_token(
        s: &mut Session,
        hash: &str,
        now: DateTime<FixedOffset>,
        ctx: &RequestContext,
    ) -> Result<(), DbError> {
        ServiceState::expire_presented_token(s, hash, now, ctx)
    }
}
