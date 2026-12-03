use crate::features;
use crate::shared::{
    clock::{Clock, business_date},
    db::Db,
};
use axum::response::IntoResponse;
use axum::response::Response;
use bank_common::core_rpc::accounts::{AccountBalance, CustomerAccounts, HistoryPage, HistoryRead};
use bank_common::core_rpc::internal::{ClockAdvance, ClockSet};
use bank_common::core_rpc::*;
use bank_common::shared::{db::DbError, telemetry::RequestStats};
pub struct LocalCoreOps {
    db: Db,
    clock: Clock,
}
impl LocalCoreOps {
    pub fn new(db: Db, clock: Clock) -> Self {
        Self { db, clock }
    }
}
impl CoreOps for LocalCoreOps {
    fn seed_accounts<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
        command: internal::SeedAccounts,
    ) -> CoreFuture<'a, Result<Vec<internal::SeededAccount>, DbError>> {
        Box::pin(features::internal::seed_accounts(&self.db, stats, command))
    }
    fn post_movement_typed<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
        command: &'a movements::MovementCommand,
    ) -> CoreFuture<
        'a,
        Result<Result<movements::MovementResponse, CoreMovementRpcError>, movements::MovementError>,
    > {
        Box::pin(async move {
            if business_date(command.now)
                <= self
                    .clock
                    .state()
                    .await
                    .map_err(movements::MovementError::Db)?
                    .rolled_through
            {
                return Ok(Err(CoreMovementRpcError::ClosedBusinessDay));
            }
            match crate::core_rpc::movements::execute(&self.db, stats, command.clone()).await {
                Ok(r) => Ok(Ok(r)),
                Err(movements::MovementError::Db(DbError::Busy)) => {
                    Ok(Err(CoreMovementRpcError::Busy))
                }
                Err(e) => Err(e),
            }
        })
    }
    fn get_movement<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
        product_domain: &'a str,
        caller_id: &'a str,
        key: &'a str,
    ) -> CoreFuture<'a, Result<Option<movements::MovementRecord>, movements::MovementError>> {
        Box::pin(async move {
            let scope = movements::validated_scope(product_domain, caller_id, key)
                .ok_or(movements::MovementError::Invalid)?;
            crate::core_rpc::movements::lookup(&self.db, stats, scope, key.to_owned())
                .await
                .map_err(movements::MovementError::Db)
        })
    }
    fn clock_set<'a>(
        &'a self,
        ctx: &'a bank_common::shared::context::RequestContext,
        body: &'a ClockSet,
    ) -> CoreFuture<'a, Result<Response, DbError>> {
        Box::pin(async move {
            Ok(match self.clock.set(body.business_time).await {
                Ok(clock) => bank_common::shared::api::ok(ctx, clock),
                Err(error) => internal::clock_error(ctx, error).into_response(),
            })
        })
    }
    fn clock_advance<'a>(
        &'a self,
        ctx: &'a bank_common::shared::context::RequestContext,
        body: &'a ClockAdvance,
    ) -> CoreFuture<'a, Result<Response, DbError>> {
        Box::pin(async move {
            Ok(match self.clock.advance(body.seconds).await {
                Ok(clock) => bank_common::shared::api::ok(ctx, clock),
                Err(error) => internal::clock_error(ctx, error).into_response(),
            })
        })
    }
    fn clock_go_live<'a>(
        &'a self,
        ctx: &'a bank_common::shared::context::RequestContext,
    ) -> CoreFuture<'a, Result<Response, DbError>> {
        Box::pin(async move {
            Ok(match self.clock.go_live().await {
                Ok(clock) => bank_common::shared::api::ok(ctx, clock),
                Err(error) => internal::clock_error(ctx, error).into_response(),
            })
        })
    }
    fn healthz<'a>(&'a self) -> CoreFuture<'a, Result<CoreHealth, DbError>> {
        Box::pin(async move { Ok(CoreHealth::Local) })
    }
    fn read_customer_accounts<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
        customer_id: i64,
    ) -> CoreFuture<'a, Result<CustomerAccounts, DbError>> {
        Box::pin(features::accounts::core::read_customer_accounts(
            &self.db,
            stats,
            customer_id,
        ))
    }
    fn read_balance<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
        customer_id: i64,
        fintech_use_num: &'a str,
    ) -> CoreFuture<'a, Result<Option<AccountBalance>, DbError>> {
        Box::pin(features::accounts::core::read_balance(
            &self.db,
            stats,
            customer_id,
            fintech_use_num,
        ))
    }
    fn read_history<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
        read: HistoryRead,
    ) -> CoreFuture<'a, Result<Option<HistoryPage>, DbError>> {
        Box::pin(features::accounts::core::read_history(
            &self.db, stats, read,
        ))
    }
    fn execute_transfer<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
        command: transfers::TransferCommand,
    ) -> CoreFuture<'a, Result<transfers::TransferAttempt, DbError>> {
        Box::pin(features::transfers::core::execute_transfer(
            &self.db, stats, command,
        ))
    }
    fn read_transfer_results<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
        customer_id: i64,
        org_bank_tran_ids: Vec<String>,
    ) -> CoreFuture<'a, Result<Vec<transfers::TransferResultRecord>, DbError>> {
        Box::pin(features::transfers::core::read_results(
            &self.db,
            stats,
            customer_id,
            org_bank_tran_ids,
        ))
    }
    fn inquire_recipient<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
        bank_code: String,
        account_num: String,
    ) -> CoreFuture<'a, Result<Result<String, payees::RecipientRejection>, DbError>> {
        Box::pin(features::payees::core::inquire_recipient(
            &self.db,
            stats,
            bank_code,
            account_num,
        ))
    }
    fn register_payee<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
        command: payees::RegisterPayeeCommand,
    ) -> CoreFuture<'a, Result<payees::RegisterPayeeOutcome, DbError>> {
        Box::pin(features::payees::core::register_payee(
            &self.db, stats, command,
        ))
    }
    fn list_payees<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
        customer_id: i64,
    ) -> CoreFuture<'a, Result<Vec<payees::PayeeRecord>, DbError>> {
        Box::pin(features::payees::core::list_payees(
            &self.db,
            stats,
            customer_id,
        ))
    }
    fn delete_payee<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
        command: payees::DeletePayeeCommand,
    ) -> CoreFuture<'a, Result<bool, DbError>> {
        Box::pin(features::payees::core::delete_payee(
            &self.db, stats, command,
        ))
    }
    fn read_deposit_products<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
    ) -> CoreFuture<'a, Result<Vec<deposits::ProductCatalogItem>, DbError>> {
        Box::pin(features::deposits::core::read_products(&self.db, stats))
    }
    fn read_deposit_detail<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
        id: i64,
        customer_id: i64,
    ) -> CoreFuture<'a, Result<Option<deposits::DepositDetail>, DbError>> {
        Box::pin(features::deposits::core::read_detail(
            &self.db,
            stats,
            id,
            customer_id,
        ))
    }
    fn read_deposit_identity<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
        id: i64,
        customer_id: i64,
    ) -> CoreFuture<'a, Result<Option<deposits::Identity>, DbError>> {
        Box::pin(features::deposits::core::read_identity(
            &self.db,
            stats,
            id,
            customer_id,
        ))
    }
    fn execute_deposit<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
        plan: deposits::Plan,
    ) -> CoreFuture<'a, Result<deposits::Attempt, DbError>> {
        Box::pin(features::deposits::core::execute(&self.db, stats, plan))
    }
    fn read_loan_detail<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
        id: i64,
        customer_id: i64,
    ) -> CoreFuture<'a, Result<Option<loans::LoanDetail>, DbError>> {
        Box::pin(features::loans::core::read_detail(
            &self.db,
            stats,
            id,
            customer_id,
        ))
    }
    fn execute_loan<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
        plan: loans::Plan,
    ) -> CoreFuture<'a, Result<loans::Attempt, DbError>> {
        Box::pin(features::loans::core::execute(&self.db, stats, plan))
    }
    fn atm_balance<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
        plan: atm::Plan,
    ) -> CoreFuture<'a, Result<atm::Attempt, DbError>> {
        Box::pin(features::atm::core::execute(&self.db, stats, plan))
    }
    fn atm_cash<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
        plan: atm::Plan,
    ) -> CoreFuture<'a, Result<atm::Attempt, DbError>> {
        Box::pin(features::atm::core::execute(&self.db, stats, plan))
    }
    fn cards_payments<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
        plan: cards::Plan,
    ) -> CoreFuture<'a, Result<cards::Attempt, DbError>> {
        Box::pin(features::cards::core::execute(&self.db, stats, plan))
    }
    fn inbound_deposits<'a>(
        &'a self,
        _request_id: &'a str,
        stats: &'a RequestStats,
        plan: inbound::Plan,
    ) -> CoreFuture<'a, Result<inbound::Attempt, DbError>> {
        Box::pin(features::inbound::core::execute(&self.db, stats, plan))
    }
}
