use super::core::{self, Operation, Plan};
use super::*;
use axum::body::Bytes;

async fn run(
    state: AppState,
    stats: RequestStats,
    identity: IdentitySlot,
    plan: Plan,
) -> Result<Response, ApiError> {
    let ctx = plan.ctx.clone();
    let kind = plan.op.kind();
    let r = if let Some(client) = &state.core_client {
        if plan.op.cash() {
            client.atm_cash(&ctx.request_id, &stats, &plan).await
        } else {
            client.atm_balance(&ctx.request_id, &stats, &plan).await
        }
    } else {
        core::execute(&state.db, &stats, plan).await
    }
    .map_err(|e| outcome::map_db_error(&ctx, "atm", &e))?;
    if let Some((terminal, session, account)) = r.identity {
        let mut identity = identity.lock().unwrap_or_else(|e| e.into_inner());
        identity.terminal_id = Some(terminal);
        identity.session_id = Some(session);
        identity.account_no = Some(account);
    }
    let status = StatusCode::from_u16(r.status).map_err(|_| ApiError::internal(&ctx))?;
    let code = codes::known(&r.code).unwrap_or(codes::SYSTEM_ERROR);
    let message = match code {
        codes::SUCCESS => "",
        codes::BANK_REJECTED => "참가기관 거부",
        codes::INVALID_PARAMETER => "요청 항목 오류",
        codes::UNAUTHORIZED => "인증 실패",
        codes::DUPLICATE_REQUEST => "중복 요청",
        _ => "시스템 오류",
    };
    let mut response = api::respond(&ctx, status, code, message, r.body);
    outcome::annotate(
        &mut response,
        None,
        Some(kind.into()),
        r.replayed.then_some(true),
    );
    Ok(response)
}
fn token(headers: &HeaderMap) -> Option<String> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(auth::token_hash)
}
macro_rules! cash_handler {
    ($name:ident, $op:expr) => {
        pub(super) async fn $name(
            BusinessTime(now): BusinessTime,
            State(state): State<AppState>,
            ctx: RequestContext,
            Extension(stats): Extension<RequestStats>,
            Extension(identity): Extension<IdentitySlot>,
            (TerminalToken(digest), headers): (TerminalToken, HeaderMap),
            body: Bytes,
        ) -> Result<Response, ApiError> {
            let limits = state.limits;
            run(
                state,
                stats,
                identity,
                Plan {
                    ctx,
                    now,
                    terminal_digest: digest,
                    hash: token(&headers),
                    op: $op,
                    cash: serde_json::from_slice(&body).ok(),
                    atm_withdraw: limits.atm_withdraw,
                    atm_withdraw_daily: limits.atm_withdraw_daily,
                },
            )
            .await
        }
    };
}
cash_handler!(withdraw, Operation::Withdraw);
cash_handler!(deposit, Operation::Deposit);
pub(super) async fn balance(
    BusinessTime(now): BusinessTime,
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    Extension(identity): Extension<IdentitySlot>,
    (TerminalToken(digest), headers): (TerminalToken, HeaderMap),
) -> Result<Response, ApiError> {
    let limits = state.limits;
    run(
        state,
        stats,
        identity,
        Plan {
            ctx,
            now,
            terminal_digest: digest,
            hash: token(&headers),
            op: Operation::Balance,
            cash: None,
            atm_withdraw: limits.atm_withdraw,
            atm_withdraw_daily: limits.atm_withdraw_daily,
        },
    )
    .await
}
