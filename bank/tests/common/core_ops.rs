use axum::response::{IntoResponse, Response};
use bank::app::AppState;
use bank_common::core_rpc::accounts::{AccountBalance, CustomerAccounts, HistoryPage, HistoryRead};
use bank_common::core_rpc::internal::{ClockAdvance, ClockSet};
use bank_common::core_rpc::*;
use bank_common::shared::{context::RequestContext, db::DbError, telemetry::RequestStats};
use std::sync::Arc;

pub fn interrupted_service(state: AppState) -> axum::Router {
    let mut state = state.service_state();
    state.core = Arc::new(InterruptedCore(state.core));
    bank_service::app::service_router(state)
}

struct InterruptedCore(Arc<dyn CoreOps>);

macro_rules! delegate {
    ($name:ident($($arg:ident: $ty:ty),* $(,)?) -> $result:ty) => {
        fn $name<'a>(&'a self, $($arg: $ty),*) -> CoreFuture<'a, $result> {
            self.0.$name($($arg),*)
        }
    };
}

impl CoreOps for InterruptedCore {
    delegate!(
        seed_accounts(
            request_id: &'a str,
            stats: &'a RequestStats,
            command: internal::SeedAccounts,
        ) -> Result<Vec<internal::SeededAccount>, DbError>
    );
    fn post_movement_typed<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        command: &'a movements::MovementCommand,
    ) -> CoreFuture<
        'a,
        Result<
            Result<movements::MovementResponse, MovementDispatchError>,
            movements::MovementError,
        >,
    > {
        Box::pin(async move {
            match self
                .0
                .post_movement_typed(request_id, stats, command)
                .await?
            {
                Ok(_) => Err(movements::MovementError::Db(DbError::Closed)),
                Err(error) => Ok(Err(error)),
            }
        })
    }

    delegate!(
        get_movement(
            request_id: &'a str,
            stats: &'a RequestStats,
            product_domain: &'a str,
            caller_id: &'a str,
            key: &'a str,
        )
            -> Result<Option<movements::MovementRecord>, movements::MovementError>
    );
    delegate!(clock_set(ctx: &'a RequestContext, body: &'a ClockSet) -> Result<Response, DbError>);
    delegate!(
        clock_advance(ctx: &'a RequestContext, body: &'a ClockAdvance) -> Result<Response, DbError>
    );
    fn clock_go_live<'a>(
        &'a self,
        _ctx: &'a RequestContext,
    ) -> CoreFuture<'a, Result<Response, DbError>> {
        Box::pin(async { Ok(axum::Json(serde_json::json!({"rsp_code":"A0000"})).into_response()) })
    }

    delegate!(
        read_customer_accounts(
            request_id: &'a str,
            stats: &'a RequestStats,
            customer_id: i64,
        ) -> Result<CustomerAccounts, DbError>
    );
    delegate!(
        read_balance(
            request_id: &'a str,
            stats: &'a RequestStats,
            customer_id: i64,
            fintech_use_num: &'a str,
        ) -> Result<Option<AccountBalance>, DbError>
    );
    delegate!(
        read_history(
            request_id: &'a str,
            stats: &'a RequestStats,
            read: HistoryRead,
        ) -> Result<Option<HistoryPage>, DbError>
    );
    delegate!(
        execute_transfer(
            request_id: &'a str,
            stats: &'a RequestStats,
            command: transfers::TransferCommand,
        ) -> Result<transfers::TransferAttempt, DbError>
    );
    delegate!(
        read_transfer_results(
            request_id: &'a str,
            stats: &'a RequestStats,
            customer_id: i64,
            org_bank_tran_ids: Vec<String>,
        ) -> Result<Vec<transfers::TransferResultRecord>, DbError>
    );
    delegate!(
        inquire_recipient(
            request_id: &'a str,
            stats: &'a RequestStats,
            bank_code: String,
            account_num: String,
        ) -> Result<Result<String, payees::RecipientRejection>, DbError>
    );
    delegate!(
        register_payee(
            request_id: &'a str,
            stats: &'a RequestStats,
            command: payees::RegisterPayeeCommand,
        ) -> Result<payees::RegisterPayeeOutcome, DbError>
    );
    delegate!(
        list_payees(
            request_id: &'a str,
            stats: &'a RequestStats,
            customer_id: i64,
        ) -> Result<Vec<payees::PayeeRecord>, DbError>
    );
    delegate!(
        delete_payee(
            request_id: &'a str,
            stats: &'a RequestStats,
            command: payees::DeletePayeeCommand,
        ) -> Result<bool, DbError>
    );
    delegate!(
        read_deposit_products(
            request_id: &'a str,
            stats: &'a RequestStats,
        ) -> Result<Vec<deposits::ProductCatalogItem>, DbError>
    );
    delegate!(
        read_deposit_detail(
            request_id: &'a str,
            stats: &'a RequestStats,
            id: i64,
            customer_id: i64,
        ) -> Result<Option<deposits::DepositDetail>, DbError>
    );
    delegate!(
        read_deposit_identity(
            request_id: &'a str,
            stats: &'a RequestStats,
            id: i64,
            customer_id: i64,
        ) -> Result<Option<deposits::Identity>, DbError>
    );
    delegate!(
        execute_deposit(
            request_id: &'a str,
            stats: &'a RequestStats,
            plan: deposits::Plan,
        ) -> Result<deposits::Attempt, DbError>
    );
    delegate!(
        read_loan_detail(
            request_id: &'a str,
            stats: &'a RequestStats,
            id: i64,
            customer_id: i64,
        ) -> Result<Option<loans::LoanDetail>, DbError>
    );
    delegate!(
        execute_loan(
            request_id: &'a str,
            stats: &'a RequestStats,
            plan: loans::Plan,
        ) -> Result<loans::Attempt, DbError>
    );
    delegate!(
        atm_balance(
            request_id: &'a str,
            stats: &'a RequestStats,
            plan: atm::Plan,
        ) -> Result<atm::Attempt, DbError>
    );
    delegate!(
        atm_cash(
            request_id: &'a str,
            stats: &'a RequestStats,
            plan: atm::Plan,
        ) -> Result<atm::Attempt, DbError>
    );
    delegate!(
        cards_payments(
            request_id: &'a str,
            stats: &'a RequestStats,
            plan: cards::Plan,
        ) -> Result<cards::Attempt, DbError>
    );
    delegate!(
        inbound_deposits(
            request_id: &'a str,
            stats: &'a RequestStats,
            plan: inbound::Plan,
        ) -> Result<inbound::Attempt, DbError>
    );
}
