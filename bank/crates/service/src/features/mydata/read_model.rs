use super::withdrawable_amount;
use crate::{
    shared::{
        api::fields::{BANK_CODE, BANK_NAME},
        db::{DbError, Session, SqlStmt},
    },
    sql_stmt,
};
use serde::Serialize;
const SET_READ_ONLY: SqlStmt = sql_stmt!("mydata.set_read_only", "sql/set_read_only.sql");
#[derive(Serialize)]
pub(super) struct ProductCatalogView {
    product_id: i64,
    product_type: String,
    name: String,
    terms_id: i64,
    version: i64,
    term_months: Option<i64>,
    min_amount: i64,
    max_amount: i64,
    early_close_ok: bool,
}

#[derive(Serialize)]
pub(super) struct InstitutionView {
    institution_code: &'static str,
    institution_name: &'static str,
    products: Vec<ProductCatalogView>,
    institution_type: &'static str,
    services: [&'static str; 8],
}

#[derive(Serialize)]
pub(super) struct AccountView {
    account_no: String,
    subtype: String,
    status: String,
    product_name: String,
    balance_amt: i64,
    withdrawable_amt: i64,
}

#[derive(Serialize)]
pub(super) struct InstallmentView {
    contract_no: String,
    linked_account_no: String,
    status: String,
    principal: i64,
    remaining_principal: i64,
    installment_count: i64,
    opened_at: String,
    balance_amt: i64,
    withdrawable_amt: i64,
}

#[derive(Serialize)]
pub(super) struct InsuranceView {
    policy_no: String,
    linked_account_no: String,
    product_code: String,
    status: String,
    monthly_premium: i64,
    coverage_limit: i64,
    total_paid_claims: i64,
    opened_at: String,
    balance_amt: i64,
    withdrawable_amt: i64,
}

#[derive(Serialize)]
pub(super) struct SavingsView {
    plan_no: String,
    linked_account_no: String,
    status: String,
    monthly_amount: i64,
    term_months: i64,
    total_paid_amount: i64,
    opened_at: String,
    balance_amt: i64,
    withdrawable_amt: i64,
}

#[derive(Serialize)]
pub(super) struct InvestmentView {
    inv_account_no: String,
    linked_account_no: String,
    status: String,
    cash_balance: i64,
    holdings_value: i64,
    opened_at: String,
    balance_amt: i64,
    withdrawable_amt: i64,
}

#[derive(Serialize)]
pub(super) struct PensionView {
    pension_no: String,
    linked_account_no: String,
    pension_type: String,
    status: String,
    total_contributed: i64,
    total_withdrawn: i64,
    total_received: i64,
    opened_at: String,
    balance_amt: i64,
    withdrawable_amt: i64,
}

#[derive(Serialize)]
pub(super) struct AccountsProjection {
    institution_code: &'static str,
    institution_name: &'static str,
    accounts: Vec<AccountView>,
    installments: Vec<InstallmentView>,
    insurances: Vec<InsuranceView>,
    savings: Vec<SavingsView>,
    investments: Vec<InvestmentView>,
    pensions: Vec<PensionView>,
}

#[derive(Serialize)]
pub(super) struct TransactionView {
    seq: i64,
    transfer_id: i64,
    transfer_kind: String,
    channel: String,
    inout_type: String,
    tran_type: String,
    tran_amt: i64,
    balance_after_amt: i64,
    print_content: Option<String>,
    occurred_at: String,
}

#[derive(Serialize)]
pub(super) struct TransactionsProjection {
    institution_code: &'static str,
    account_no: String,
    transactions: Vec<TransactionView>,
    next_before_seq: Option<i64>,
}

type ProductRow = (i64, String, String, i64, i64, Option<i64>, i64, i64, String);

type AccountRow = (String, String, String, String, i64);

type InstallmentRow = (String, String, String, i64, i64, i64, String);

type InsuranceRow = (String, String, String, String, i64, i64, i64, String);

type SavingsRow = (String, String, String, i64, i64, i64, String);

type InvestmentRow = (String, String, String, i64, i64, String);

type PensionRow = (String, String, String, String, i64, i64, i64, i64, String);

type TransactionRow = (
    i64,
    i64,
    String,
    String,
    String,
    String,
    i64,
    i64,
    Option<String>,
    String,
);

const PRODUCTS: SqlStmt = sql_stmt!("mydata.select_products", "sql/select_products.sql");
const ACCOUNTS: SqlStmt = sql_stmt!("mydata.select_accounts", "sql/select_accounts.sql");
const INSTALLMENTS: SqlStmt =
    sql_stmt!("mydata.select_installments", "sql/select_installments.sql");
const INSURANCES: SqlStmt = sql_stmt!("mydata.select_insurances", "sql/select_insurances.sql");
const SAVINGS: SqlStmt = sql_stmt!("mydata.select_savings", "sql/select_savings.sql");
const INVESTMENTS: SqlStmt = sql_stmt!("mydata.select_investments", "sql/select_investments.sql");
const PENSIONS: SqlStmt = sql_stmt!("mydata.select_pensions", "sql/select_pensions.sql");
const TRANSACTIONS: SqlStmt =
    sql_stmt!("mydata.select_transactions", "sql/select_transactions.sql");
const ACCOUNT_OWNER: SqlStmt = sql_stmt!(
    "mydata.select_account_owner",
    "sql/select_account_owner.sql"
);

pub(super) fn load_institutions(s: &mut Session) -> Result<InstitutionView, DbError> {
    let rows: Vec<ProductRow> = s.query_all(&PRODUCTS, &[])?;
    let products: Vec<ProductCatalogView> = rows
        .into_iter()
        .map(
            |(
                product_id,
                product_type,
                name,
                terms_id,
                version,
                term_months,
                min_amount,
                max_amount,
                early_close_ok,
            )| {
                ProductCatalogView {
                    product_id,
                    product_type,
                    name,
                    terms_id,
                    version,
                    term_months,
                    min_amount,
                    max_amount,
                    early_close_ok: early_close_ok == "Y",
                }
            },
        )
        .collect();
    Ok(InstitutionView {
        institution_code: BANK_CODE,
        institution_name: BANK_NAME,
        products,
        institution_type: "SALTATION",
        services: [
            "DEMAND",
            "TERM",
            "LOAN",
            "INSTALLMENT",
            "INSURANCE",
            "SAVINGS",
            "INVESTMENT",
            "PENSION",
        ],
    })
}

pub(super) fn load_accounts(
    s: &mut Session,
    customer_id: i64,
) -> Result<AccountsProjection, DbError> {
    s.execute(&SET_READ_ONLY, &[])?;
    let projection = query_accounts(s, customer_id);
    let rollback_result = s.rollback();
    projection.and_then(|value| rollback_result.map(|()| value))
}

fn query_accounts(s: &mut Session, customer_id: i64) -> Result<AccountsProjection, DbError> {
    let rows: Vec<AccountRow> = s.query_all(&ACCOUNTS, &[&customer_id])?;
    let accounts: Vec<AccountView> = rows
        .into_iter()
        .map(|(account_no, subtype, status, product_name, balance_amt)| {
            let withdrawable_amt = withdrawable_amount(&subtype, &status, balance_amt);
            AccountView {
                account_no,
                subtype,
                status,
                product_name,
                balance_amt,
                withdrawable_amt,
            }
        })
        .collect();
    let rows: Vec<InstallmentRow> = s.query_all(&INSTALLMENTS, &[&customer_id])?;
    let installments: Vec<InstallmentView> = rows
        .into_iter()
        .map(
            |(
                contract_no,
                linked_account_no,
                status,
                principal,
                remaining_principal,
                installment_count,
                opened_at,
            )| {
                InstallmentView {
                    contract_no,
                    linked_account_no,
                    status,
                    principal,
                    remaining_principal,
                    installment_count,
                    opened_at,
                    balance_amt: remaining_principal,
                    withdrawable_amt: 0i64,
                }
            },
        )
        .collect();
    let rows: Vec<InsuranceRow> = s.query_all(&INSURANCES, &[&customer_id])?;
    let insurances: Vec<InsuranceView> = rows
        .into_iter()
        .map(
            |(
                policy_no,
                linked_account_no,
                product_code,
                status,
                monthly_premium,
                coverage_limit,
                total_paid_claims,
                opened_at,
            )| {
                InsuranceView {
                    policy_no,
                    linked_account_no,
                    product_code,
                    status,
                    monthly_premium,
                    coverage_limit,
                    total_paid_claims,
                    opened_at,
                    balance_amt: (coverage_limit - total_paid_claims).max(0),
                    withdrawable_amt: 0i64,
                }
            },
        )
        .collect();
    let rows: Vec<SavingsRow> = s.query_all(&SAVINGS, &[&customer_id])?;
    let savings: Vec<SavingsView> = rows
        .into_iter()
        .map(
            |(
                plan_no,
                linked_account_no,
                status,
                monthly_amount,
                term_months,
                total_paid_amount,
                opened_at,
            )| {
                let balance_amt = if status == "CLOSED" {
                    0
                } else {
                    total_paid_amount
                };
                SavingsView {
                    plan_no,
                    linked_account_no,
                    status,
                    monthly_amount,
                    term_months,
                    total_paid_amount,
                    opened_at,
                    balance_amt,
                    withdrawable_amt: 0i64,
                }
            },
        )
        .collect();
    let rows: Vec<InvestmentRow> = s.query_all(&INVESTMENTS, &[&customer_id])?;
    let investments: Vec<InvestmentView> = rows
        .into_iter()
        .map(
            |(
                inv_account_no,
                linked_account_no,
                status,
                cash_balance,
                holdings_value,
                opened_at,
            )| {
                InvestmentView {
                    inv_account_no,
                    linked_account_no,
                    status,
                    cash_balance,
                    holdings_value,
                    opened_at,
                    balance_amt: cash_balance.saturating_add(holdings_value),
                    withdrawable_amt: 0i64,
                }
            },
        )
        .collect();
    let rows: Vec<PensionRow> = s.query_all(&PENSIONS, &[&customer_id])?;
    let pensions: Vec<PensionView> = rows
        .into_iter()
        .map(
            |(
                pension_no,
                linked_account_no,
                pension_type,
                status,
                total_contributed,
                total_withdrawn,
                total_received,
                balance,
                opened_at,
            )| {
                PensionView {
                    pension_no,
                    linked_account_no,
                    pension_type,
                    status,
                    total_contributed,
                    total_withdrawn,
                    total_received,
                    opened_at,
                    balance_amt: balance,
                    withdrawable_amt: 0i64,
                }
            },
        )
        .collect();
    Ok(AccountsProjection {
        institution_code: BANK_CODE,
        institution_name: BANK_NAME,
        accounts,
        installments,
        insurances,
        savings,
        investments,
        pensions,
    })
}

pub(super) fn load_transactions(
    s: &mut Session,
    customer_id: i64,
    account_no: String,
    q: super::Filters,
    limit: i64,
) -> Result<Option<TransactionsProjection>, DbError> {
    let Some(id): Option<i64> = s.query_opt(&ACCOUNT_OWNER, &[&account_no, &customer_id])? else {
        return Ok(None);
    };
    let rows: Vec<TransactionRow> = s.query_all(
        &TRANSACTIONS,
        &[&id, &q.before_seq, &q.from_date, &q.to_date, &(limit + 1)],
    )?;
    let mut transactions: Vec<TransactionView> = rows
        .into_iter()
        .map(
            |(
                seq,
                transfer_id,
                transfer_kind,
                channel,
                inout_type,
                tran_type,
                tran_amt,
                balance_after_amt,
                print_content,
                occurred_at,
            )| {
                TransactionView {
                    seq,
                    transfer_id,
                    transfer_kind,
                    channel,
                    inout_type,
                    tran_type,
                    tran_amt,
                    balance_after_amt,
                    print_content,
                    occurred_at,
                }
            },
        )
        .collect();

    let next_before_seq = if transactions.len() > limit as usize {
        transactions.pop();
        transactions.last().map(|v| v.seq)
    } else {
        None
    };
    Ok(Some(TransactionsProjection {
        institution_code: BANK_CODE,
        account_no,
        transactions,
        next_before_seq,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_serializes_exact_fields_and_integer_amounts() {
        for (subtype, expected) in [("DEMAND", 9007199254740993_i64), ("TERM", 0)] {
            let balance_amt = 9007199254740993;
            let account = AccountView {
                account_no: "A".into(),
                subtype: subtype.into(),
                status: "ACTIVE".into(),
                product_name: "Deposit".into(),
                balance_amt,
                withdrawable_amt: withdrawable_amount(subtype, "ACTIVE", balance_amt),
            };
            assert_eq!(
                serde_json::to_value(account).unwrap(),
                serde_json::json!({
                    "account_no":"A","subtype":subtype,"status":"ACTIVE","product_name":"Deposit",
                    "balance_amt":balance_amt,"withdrawable_amt":expected
                })
            );
        }
    }

    #[test]
    fn product_serializes_nullable_term_and_boolean_flag() {
        let product = ProductCatalogView {
            product_id: 1,
            product_type: "DEMAND".into(),
            name: "Deposit".into(),
            terms_id: 2,
            version: 3,
            term_months: None,
            min_amount: 0,
            max_amount: i64::MAX,
            early_close_ok: true,
        };
        assert_eq!(
            serde_json::to_value(product).unwrap(),
            serde_json::json!({
                "product_id":1,"product_type":"DEMAND","name":"Deposit","terms_id":2,
                "version":3,"term_months":null,"min_amount":0,"max_amount":i64::MAX,"early_close_ok":true
            })
        );
    }

    #[test]
    fn empty_transaction_page_serializes_null_cursor() {
        let page = TransactionsProjection {
            institution_code: BANK_CODE,
            account_no: "A".into(),
            transactions: vec![],
            next_before_seq: None,
        };
        assert_eq!(
            serde_json::to_value(page).unwrap(),
            serde_json::json!({
                "institution_code":"998","account_no":"A","transactions":[],"next_before_seq":null
            })
        );
    }
}
