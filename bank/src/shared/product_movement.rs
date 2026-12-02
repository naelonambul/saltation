use crate::app::AppState;
use crate::core_rpc::movements::{self, MovementCommand, MovementError, MovementResponse};
use crate::core_rpc::product_token;
use crate::shared::db::DbError;
use crate::shared::telemetry::RequestStats;

pub async fn execute(
    state: &AppState,
    stats: &RequestStats,
    command: MovementCommand,
) -> Result<MovementResponse, MovementError> {
    if let Some(client) = &state.core_client {
        let signing_key = std::env::var("SALTATION_CORE_PRODUCT_SIGNING_KEY")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                MovementError::Db(DbError::Config(
                    "SALTATION_CORE_PRODUCT_SIGNING_KEY is required for product movements".into(),
                ))
            })?;
        let token = product_token(&signing_key, &command.product_domain, &command.caller_id);
        match client
            .post_movement(&command.ctx.request_id, stats, &command, &token)
            .await
        {
            Ok(response) => Ok(response),
            Err(DbError::Config(message)) if message.contains("400") => Err(MovementError::Invalid),
            Err(DbError::Config(message)) if message.contains("409") => {
                Err(MovementError::Conflict)
            }
            Err(error) => Err(MovementError::Db(error)),
        }
    } else {
        movements::execute(&state.db, stats, command).await
    }
}
