use crate::core_rpc::accounts::{AccountBalance, CustomerAccounts, HistoryPage, HistoryRead};
use crate::core_rpc::internal::{ClockAdvance, ClockSet};
use crate::core_rpc::*;
use crate::shared::{db::DbError, telemetry::RequestStats};
use axum::response::Response;
pub type CoreFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;
pub enum CoreHealth {
    Local,
    Remote,
}
pub trait CoreOps: Send + Sync {
    fn seed_accounts<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        command: internal::SeedAccounts,
    ) -> CoreFuture<'a, Result<Vec<internal::SeededAccount>, DbError>>;
    fn post_movement_typed<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        command: &'a movements::MovementCommand,
    ) -> CoreFuture<
        'a,
        Result<Result<movements::MovementResponse, CoreMovementRpcError>, movements::MovementError>,
    >;
    fn get_movement<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        product_domain: &'a str,
        caller_id: &'a str,
        key: &'a str,
    ) -> CoreFuture<'a, Result<Option<movements::MovementRecord>, movements::MovementError>>;
    fn clock_set<'a>(
        &'a self,
        ctx: &'a crate::shared::context::RequestContext,
        body: &'a ClockSet,
    ) -> CoreFuture<'a, Result<Response, DbError>>;
    fn clock_advance<'a>(
        &'a self,
        ctx: &'a crate::shared::context::RequestContext,
        body: &'a ClockAdvance,
    ) -> CoreFuture<'a, Result<Response, DbError>>;
    fn clock_go_live<'a>(
        &'a self,
        ctx: &'a crate::shared::context::RequestContext,
    ) -> CoreFuture<'a, Result<Response, DbError>>;
    fn healthz<'a>(&'a self) -> CoreFuture<'a, Result<CoreHealth, DbError>>;
    fn read_customer_accounts<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        customer_id: i64,
    ) -> CoreFuture<'a, Result<CustomerAccounts, DbError>>;
    fn read_balance<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        customer_id: i64,
        fintech_use_num: &'a str,
    ) -> CoreFuture<'a, Result<Option<AccountBalance>, DbError>>;
    fn read_history<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        read: HistoryRead,
    ) -> CoreFuture<'a, Result<Option<HistoryPage>, DbError>>;
    fn execute_transfer<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        command: transfers::TransferCommand,
    ) -> CoreFuture<'a, Result<transfers::TransferAttempt, DbError>>;
    fn read_transfer_results<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        customer_id: i64,
        org_bank_tran_ids: Vec<String>,
    ) -> CoreFuture<'a, Result<Vec<transfers::TransferResultRecord>, DbError>>;
    fn inquire_recipient<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        bank_code: String,
        account_num: String,
    ) -> CoreFuture<'a, Result<Result<String, payees::RecipientRejection>, DbError>>;
    fn register_payee<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        command: payees::RegisterPayeeCommand,
    ) -> CoreFuture<'a, Result<payees::RegisterPayeeOutcome, DbError>>;
    fn list_payees<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        customer_id: i64,
    ) -> CoreFuture<'a, Result<Vec<payees::PayeeRecord>, DbError>>;
    fn delete_payee<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        command: payees::DeletePayeeCommand,
    ) -> CoreFuture<'a, Result<bool, DbError>>;
    fn read_deposit_products<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
    ) -> CoreFuture<'a, Result<Vec<deposits::ProductCatalogItem>, DbError>>;
    fn read_deposit_detail<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        id: i64,
        customer_id: i64,
    ) -> CoreFuture<'a, Result<Option<deposits::DepositDetail>, DbError>>;
    fn read_deposit_identity<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        id: i64,
        customer_id: i64,
    ) -> CoreFuture<'a, Result<Option<deposits::Identity>, DbError>>;
    fn execute_deposit<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        plan: deposits::Plan,
    ) -> CoreFuture<'a, Result<deposits::Attempt, DbError>>;
    fn read_loan_detail<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        id: i64,
        customer_id: i64,
    ) -> CoreFuture<'a, Result<Option<loans::LoanDetail>, DbError>>;
    fn execute_loan<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        plan: loans::Plan,
    ) -> CoreFuture<'a, Result<loans::Attempt, DbError>>;
    fn atm_balance<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        plan: atm::Plan,
    ) -> CoreFuture<'a, Result<atm::Attempt, DbError>>;
    fn atm_cash<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        plan: atm::Plan,
    ) -> CoreFuture<'a, Result<atm::Attempt, DbError>>;
    fn cards_payments<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        plan: cards::Plan,
    ) -> CoreFuture<'a, Result<cards::Attempt, DbError>>;
    fn inbound_deposits<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        plan: inbound::Plan,
    ) -> CoreFuture<'a, Result<inbound::Attempt, DbError>>;
}
