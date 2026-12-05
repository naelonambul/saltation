#![forbid(unsafe_code)]

mod common;

use axum::http::StatusCode;
use bank::core_rpc::movements::{CallerKind, MovementCommand, MovementKind, MovementReason};
use bank::core_rpc::product_token;
use bank::features::installment::InstallmentOverdueJob;
use bank::shared::auth::hex;
use bank::shared::clock::business_date;
use bank::shared::context::{Listener, RequestContext};
use bank::shared::db::{Db, DbConfig, SqlStmt};
use bank::shared::rollover::RolloverJob;
use bank::shared::telemetry::RequestStats;
use chrono::{DateTime, FixedOffset};
use common::{api, call, customer, new_id};
use serde_json::json;
use sha2::{Digest, Sha256};
static CLOCK_TEST: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
async fn mydata_installment_and_insurance_tier1_end_to_end() {
    let _clock = CLOCK_TEST.lock().await;
    let api = api().await;
    let a = customer(&api, 500_000).await;
    let b = customer(&api, 100_000).await;

    let (status, inst) = call(
        &api.public,
        "GET",
        "/mydata/v1/institutions",
        &new_id(),
        Some(&a.token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{inst}");
    assert_eq!(inst["institution_code"], "998");
    assert_eq!(inst["institution_name"], "살테이션은행");
    assert_eq!(inst["institution_type"], "SALTATION");
    assert!(inst["products"].as_array().unwrap().len() >= 3);

    let open_key = format!("inst-open-{}", new_id());
    let open_body = json!({
        "idempotency_key": open_key,
        "linked_account_no": a.account,
        "principal": 1_000_000,
        "installment_count": 3
    });
    let (status, opened) = call(
        &api.public,
        "POST",
        "/installment/v1/contracts",
        &new_id(),
        Some(&a.token),
        Some(open_body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{opened}");
    assert_eq!(opened["institution_code"], "998");
    let contract_no = opened["contract_no"].as_str().unwrap().to_owned();

    let (status, replayed) = call(
        &api.public,
        "POST",
        "/installment/v1/contracts",
        &new_id(),
        Some(&a.token),
        Some(open_body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    assert_eq!(replayed["contract_no"], contract_no);

    let (status, conflict) = call(
        &api.public,
        "POST",
        "/installment/v1/contracts",
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": open_key,
            "linked_account_no": a.account,
            "principal": 900_000,
            "installment_count": 3
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");

    let (status, detail) = call(
        &api.public,
        "GET",
        &format!("/installment/v1/contracts/{contract_no}"),
        &new_id(),
        Some(&a.token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["principal"], 1_000_000);
    assert_eq!(detail["remaining_principal"], 1_000_000);
    let schedules = detail["schedules"].as_array().unwrap();
    assert_eq!(schedules.len(), 3);
    assert_eq!(schedules[0]["scheduled_amt"], 333_333);
    assert_eq!(schedules[1]["scheduled_amt"], 333_333);
    assert_eq!(schedules[2]["scheduled_amt"], 333_334);

    let now = api.state.clock.state().await.unwrap().business_time;
    let future_date = business_date(now)
        .checked_add_months(chrono::Months::new(2))
        .unwrap();
    InstallmentOverdueJob
        .run(&api.state.db, future_date, now)
        .await
        .expect("overdue rollover");
    let (status, overdue_detail) = call(
        &api.public,
        "GET",
        &format!("/installment/v1/contracts/{contract_no}"),
        &new_id(),
        Some(&a.token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{overdue_detail}");
    assert_eq!(overdue_detail["schedules"][0]["status"], "OVERDUE");

    let (status, repay1) = call(
        &api.public,
        "POST",
        &format!("/installment/v1/contracts/{contract_no}/repay"),
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": format!("repay-1-{}", new_id()),
            "amount": 400_000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{repay1}");
    assert_eq!(repay1["amount"], 400_000);

    let (status, repay2) = call(
        &api.public,
        "POST",
        &format!("/installment/v1/contracts/{contract_no}/repay"),
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": format!("repay-2-{}", new_id()),
            "amount": 600_000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{repay2}");

    let (status, closed_detail) = call(
        &api.public,
        "GET",
        &format!("/installment/v1/contracts/{contract_no}"),
        &new_id(),
        Some(&a.token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{closed_detail}");
    assert_eq!(closed_detail["status"], "CLOSED");
    assert_eq!(closed_detail["remaining_principal"], 0);

    let enroll_key = format!("pol-open-{}", new_id());
    let (status, enrolled) = call(
        &api.public,
        "POST",
        "/insurance/v1/policies",
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": enroll_key,
            "linked_account_no": a.account,
            "product_code": "HEALTH",
            "monthly_premium": 50_000,
            "coverage_limit": 2_000_000,
            "term_months": 12
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{enrolled}");
    assert_eq!(enrolled["institution_code"], "998");
    let policy_no = enrolled["policy_no"].as_str().unwrap().to_owned();

    let (status, paid) = call(
        &api.public,
        "POST",
        &format!("/insurance/v1/policies/{policy_no}/premiums/pay"),
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": enroll_key,
            "billing_seq": 2
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{paid}");
    assert_eq!(paid["billing_seq"], 2);

    let (status, claim_ok) = call(
        &api.public,
        "POST",
        &format!("/insurance/v1/policies/{policy_no}/claims"),
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": format!("claim-1-{}", new_id()),
            "claim_type": "HOSPITAL",
            "incident_date": "2026-01-01",
            "claim_amount": 300_000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{claim_ok}");
    assert_eq!(claim_ok["status"], "APPROVED");
    assert_eq!(claim_ok["approved_amount"], 300_000);
    assert!(claim_ok["claim_decided_at"].is_string());
    assert!(claim_ok["bank_settled_at"].is_string());

    let (status, claim_rej) = call(
        &api.public,
        "POST",
        &format!("/insurance/v1/policies/{policy_no}/claims"),
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": format!("claim-2-{}", new_id()),
            "claim_type": "HOSPITAL",
            "incident_date": "2026-01-02",
            "claim_amount": 1_800_000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{claim_rej}");
    assert_eq!(claim_rej["status"], "REJECTED");
    assert_eq!(claim_rej["approved_amount"], 0);
    assert_eq!(claim_rej["rejection_reason"], "COVERAGE_LIMIT_EXCEEDED");
    assert!(claim_rej["bank_settled_at"].is_null());

    let (status, summary) = call(
        &api.public,
        "GET",
        "/mydata/v1/accounts",
        &new_id(),
        Some(&a.token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    assert_eq!(summary["institution_code"], "998");
    let demand = summary["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["account_no"] == a.account)
        .unwrap();
    assert_eq!(demand["balance_amt"], 700_000);
    assert_eq!(demand["withdrawable_amt"], 700_000);
    assert_eq!(summary["installments"].as_array().unwrap().len(), 1);
    assert_eq!(summary["installments"][0]["withdrawable_amt"], 0);
    assert_eq!(summary["insurances"].as_array().unwrap().len(), 1);
    assert_eq!(summary["insurances"][0]["balance_amt"], 1_700_000);
    assert_eq!(summary["insurances"][0]["withdrawable_amt"], 0);

    let (status, txns) = call(
        &api.public,
        "GET",
        &format!("/mydata/v1/accounts/{}/transactions?limit=20", a.account),
        &new_id(),
        Some(&a.token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{txns}");
    assert_eq!(txns["institution_code"], "998");
    assert_eq!(txns["transactions"].as_array().unwrap().len(), 7);

    let (status, forbidden_other) = call(
        &api.public,
        "GET",
        &format!("/mydata/v1/accounts/{}/transactions", a.account),
        &new_id(),
        Some(&b.token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{forbidden_other}");
}

async fn assert_public_completion(
    api: &common::Api,
    request_id: &str,
    method: &str,
    endpoint: &str,
    status: StatusCode,
    response: &serde_json::Value,
) -> Vec<serde_json::Value> {
    let request_id = request_id.to_owned();
    let rows: Vec<String> = api
        .state
        .db
        .run(move |s| {
            s.query_all(
                &bank::sql_stmt!("test.outcome_related", "sql/outcome_related.sql"),
                &[&request_id],
            )
        })
        .await
        .unwrap();
    let events: Vec<serde_json::Value> = rows
        .iter()
        .map(|row| serde_json::from_str(row).unwrap())
        .collect();
    let completions: Vec<_> = events
        .iter()
        .filter(|event| event["event_type"] == "request.completed")
        .collect();
    assert_eq!(completions.len(), 1, "{method} {endpoint}: {events:?}");
    let completion = completions[0];
    assert_eq!(completion["payload"]["http_status"], status.as_u16());
    assert_eq!(completion["payload"]["endpoint"], endpoint);
    assert_eq!(completion["payload"]["method"], method);
    assert!(completion["payload"]["duration_ms"].as_u64().is_some());
    assert_eq!(completion["rsp_code"], response["rsp_code"]);
    assert_eq!(completion["bank_rsp_code"], response["bank_rsp_code"]);
    assert_eq!(events.last().unwrap()["event_id"], completion["event_id"]);
    events
}

#[tokio::test]
async fn mydata_tier1_split_service_and_core_http_movements() {
    let _clock = CLOCK_TEST.lock().await;
    if std::env::var("SALTATION_CORE_PRODUCT_SIGNING_KEY")
        .ok()
        .is_none_or(|v| v.trim().is_empty())
    {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .env(
                "SALTATION_CORE_PRODUCT_SIGNING_KEY",
                "tier1-product-signing-key",
            )
            .args([
                "--exact",
                "mydata_tier1_split_service_and_core_http_movements",
                "--nocapture",
            ])
            .status()
            .expect("spawn isolated split-core test");
        assert!(status.success(), "isolated split-core test failed");
        return;
    }
    let base = api().await;
    let a = customer(&base, 300_000).await;
    let rpc_token = "tier1-core-rpc-token";
    let mut core_state = base.state.clone();
    core_state.core_rpc_token = Some(rpc_token.into());
    let core_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let core_addr = core_listener.local_addr().unwrap();
    let core_task = tokio::spawn(async move {
        axum::serve(
            core_listener,
            bank::core_rpc::router().with_state(core_state),
        )
        .await
        .unwrap();
    });

    let mut service_state = base.state.clone();
    service_state.core_target = bank::app::CoreTarget::Remote(
        bank::core_rpc::CoreClient::new(format!("http://{core_addr}"), rpc_token).unwrap(),
    );
    let service_router = bank::app::service_router(service_state);

    let request_id = new_id();
    let (status, opened) = call(
        &service_router,
        "POST",
        "/installment/v1/contracts",
        &request_id,
        Some(&a.token),
        Some(json!({
            "idempotency_key": format!("split-inst-{}", new_id()),
            "linked_account_no": a.account,
            "principal": 200_000,
            "installment_count": 2
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{opened}");
    let completion_events = assert_public_completion(
        &base,
        &request_id,
        "POST",
        "/installment/v1/contracts",
        status,
        &opened,
    )
    .await;
    assert_eq!(
        completion_events
            .iter()
            .filter(|event| event["event_type"] == "product.movement")
            .count(),
        1
    );

    let request_id = new_id();
    let (status, enrolled) = call(
        &service_router,
        "POST",
        "/insurance/v1/policies",
        &request_id,
        Some(&a.token),
        Some(json!({
            "idempotency_key": format!("split-pol-{}", new_id()),
            "linked_account_no": a.account,
            "product_code": "LIFE",
            "monthly_premium": 40_000,
            "coverage_limit": 1_000_000,
            "term_months": 12
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{enrolled}");
    let completion_events = assert_public_completion(
        &base,
        &request_id,
        "POST",
        "/insurance/v1/policies",
        status,
        &enrolled,
    )
    .await;
    assert_eq!(
        completion_events
            .iter()
            .filter(|event| event["event_type"] == "product.movement")
            .count(),
        1
    );

    let request_id = new_id();
    let (status, summary) = call(
        &service_router,
        "GET",
        "/mydata/v1/accounts",
        &request_id,
        Some(&a.token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    let completion_events = assert_public_completion(
        &base,
        &request_id,
        "GET",
        "/mydata/v1/accounts",
        status,
        &summary,
    )
    .await;
    assert_eq!(completion_events.len(), 1);

    let demand = summary["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["account_no"] == a.account)
        .unwrap();
    assert_eq!(demand["balance_amt"], 460_000);
    assert_eq!(demand["withdrawable_amt"], 460_000);
    let empty = customer(&base, 0).await;
    let rejected_body = json!({
        "idempotency_key": new_id(),
        "linked_account_no": empty.account,
        "product_code": "LIFE",
        "monthly_premium": 40_000,
        "coverage_limit": 1_000_000,
        "term_months": 12
    });
    for replay in [false, true] {
        let request_id = new_id();
        let (status, rejected) = call(
            &service_router,
            "POST",
            "/insurance/v1/policies",
            &request_id,
            Some(&empty.token),
            Some(rejected_body.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{rejected}");
        let events = assert_public_completion(
            &base,
            &request_id,
            "POST",
            "/insurance/v1/policies",
            StatusCode::CONFLICT,
            &rejected,
        )
        .await;
        let movements: Vec<_> = events
            .iter()
            .filter(|event| event["event_type"] == "product.movement")
            .collect();
        assert_eq!(movements.len(), usize::from(!replay));
        if !replay {
            assert_eq!(movements[0]["outcome"], "rejected");
        }
    }
    core_task.abort();
}

const TIER1_RESERVE_POLICY: SqlStmt = SqlStmt {
    name: "test.tier1_reserve_policy",
    sql: include_str!("../crates/service/src/features/insurance/sql/reserve.sql"),
};

const TIER1_RESERVE_CONTRACT: SqlStmt = SqlStmt {
    name: "test.tier1_reserve_contract",
    sql: "INSERT INTO installment_repayment(contract_id,customer_id,idem_key,amount,occurred_at) VALUES(:1,:2,:3,100,:4)",
};

const TIER1_POSTINGS: SqlStmt = SqlStmt {
    name: "test.tier1_postings",
    sql: "SELECT COUNT(*) FROM transfer t JOIN transaction_request r ON r.request_id=t.request_id WHERE r.idem_key=:1",
};

const TIER1_POLICY_FINAL: SqlStmt = SqlStmt {
    name: "test.tier1_policy_final",
    sql: "SELECT COUNT(*) FROM insurance_operation WHERE operation_key=:1 AND result IS NOT NULL AND policy_lock IS NULL",
};

const TIER1_CONTRACT_FINAL: SqlStmt = SqlStmt {
    name: "test.tier1_contract_final",
    sql: "SELECT transfer_id,rejected,(SELECT SUM(paid_amt) FROM installment_schedule WHERE contract_id=r.contract_id) FROM installment_repayment r WHERE contract_id=:1 AND idem_key=:2",
};

const TIER1_CLOCK_SNAPSHOT: SqlStmt = SqlStmt {
    name: "test.tier1_clock_snapshot",
    sql: "SELECT business_time, TO_CHAR(rolled_through,'YYYY-MM-DD'), last_advanced_at FROM sim_clock WHERE id='X'",
};

const RESTORE_TIER1_CLOCK: SqlStmt = SqlStmt {
    name: "test.restore_tier1_clock",
    sql: "UPDATE sim_clock SET business_time=:1, rolled_through=TO_DATE(:2,'YYYY-MM-DD'), last_advanced_at=:3 WHERE id='X'",
};

async fn tier1_service(client: &bank::core_rpc::CoreClient) -> axum::Router {
    let db = Db::connect(&DbConfig::from_env().unwrap()).unwrap();
    let clock = bank::shared::clock::ReadClock::init_readonly(db.clone())
        .await
        .unwrap();
    bank_service::app::service_router(bank::app::ServiceState {
        db: db.into(),
        clock,
        core: std::sync::Arc::new(client.clone()),
        ingress: bank::app::IngressAuth::new(Some("sim-test"), Some("internal-test")).unwrap(),
        limits: Default::default(),
        maintenance_minutes: 0,
    })
}

#[tokio::test]
async fn tier1_rollover_recovery_split_core() {
    let _clock = CLOCK_TEST.lock().await;
    let mut base = api().await;
    let state = base.state.clock.state().await.unwrap();
    if std::env::var("SALTATION_TEST_EXPECT_LIVE").as_deref() == Ok("1") {
        assert_eq!(state.mode, bank::shared::clock::ClockMode::Live);
        return;
    }
    if std::env::var("TIER1_RECOVERY_CHILD").is_err() {
        let (time, rolled, advanced): (DateTime<FixedOffset>, String, DateTime<FixedOffset>) = base
            .state
            .db
            .run(|s| s.query_row(&TIER1_CLOCK_SNAPSHOT, &[]))
            .await
            .unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .env("TIER1_RECOVERY_CHILD", "1")
            .env("SALTATION_CORE_PRODUCT_SIGNING_KEY", "tier1-recovery-key")
            .args([
                "--exact",
                "tier1_rollover_recovery_split_core",
                "--nocapture",
            ])
            .status();
        base.state
            .db
            .run(move |s| {
                s.execute(&RESTORE_TIER1_CLOCK, &[&time, &rolled, &advanced])?;
                s.commit()
            })
            .await
            .unwrap();
        assert!(status.unwrap().success());
        return;
    }
    let end = bank::shared::rollover::last_instant(business_date(state.business_time));
    base.state.clock.set(end).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rpc = "tier1-recovery-rpc";
    let client =
        bank::core_rpc::CoreClient::new(format!("http://{}", listener.local_addr().unwrap()), rpc)
            .unwrap();
    base.state.core_rpc_token = Some(rpc.into());
    let core = bank::core_rpc::router().with_state(base.state.clone());
    let task = tokio::spawn(async move { axum::serve(listener, core).await.unwrap() });
    let service = tier1_service(&client).await;
    let mut pending = Vec::new();
    for posted in [true, false] {
        let a = customer(&base, 300_000).await;
        for (op, legacy) in [
            ("premium", false),
            ("repay", false),
            ("claim", false),
            ("open", false),
            ("open", true),
        ] {
            let insurance = matches!(op, "premium" | "claim");
            let credit = matches!(op, "open" | "claim");
            let (domain, caller, collection, field, suffix, open, identity) = if insurance {
                (
                    "insurance",
                    "insurance-service",
                    "/insurance/v1/policies",
                    "policy_no",
                    "premiums/pay",
                    json!({"idempotency_key":new_id(),"linked_account_no":a.account,"product_code":"LIFE","monthly_premium":40_000,"coverage_limit":1_000_000,"term_months":12}),
                    SqlStmt {
                        name: "test.tier1_policy",
                        sql: "SELECT customer_id,policy_id FROM insurance_policy WHERE policy_no=:1",
                    },
                )
            } else {
                (
                    "installment",
                    "installment-service",
                    "/installment/v1/contracts",
                    "contract_no",
                    "repay",
                    json!({"idempotency_key":new_id(),"linked_account_no":a.account,"principal":200_000,"installment_count":2}),
                    SqlStmt {
                        name: "test.tier1_contract",
                        sql: "SELECT customer_id,contract_id FROM installment_contract WHERE contract_no=:1",
                    },
                )
            };
            let (status, opened) = call(
                &service,
                "POST",
                collection,
                &new_id(),
                Some(&a.token),
                Some(open.clone()),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{opened}");
            let no = opened[field].as_str().unwrap().to_owned();
            let number = no.clone();
            let (owner, id): (i64, i64) = base
                .state
                .db
                .run(move |s| s.query_row(&identity, &[&number]))
                .await
                .unwrap();
            let key = new_id();
            let tuple = if op == "open" {
                json!([domain, op, owner, key])
            } else {
                json!([domain, op, owner, id, key])
            };
            let derived = hex(&Sha256::digest(tuple.to_string()));
            let body = match op {
                "open" => {
                    let mut b = open;
                    b["idempotency_key"] = json!(key);
                    b
                }
                "claim" => json!({
                    "idempotency_key": key,
                    "claim_type": "HOSPITAL",
                    "incident_date": business_date(end).to_string(),
                    "claim_amount": 100
                }),
                "repay" => json!({"idempotency_key":key,"amount":100}),
                _ => json!({"idempotency_key":key}),
            };
            let saved_body = if op == "claim" {
                json!({"Claim":body})
            } else {
                json!({"Premium":body})
            }
            .to_string();
            let account = a.account.clone();
            let reserve_key = key.clone();
            let movement_key = derived.clone();
            let number = no.clone();
            base.state
                .db
                .run(move |s| {
                    if insurance {
                        s.execute(
                            &TIER1_RESERVE_POLICY,
                            &[&movement_key, &number, &saved_body, &end],
                        )?;
                    } else if op == "open" {
                        s.execute(&SqlStmt{name:"test.reserve_open",sql:"INSERT INTO installment_open_request(customer_id,idem_key,linked_account_no,principal,installment_count,decided_at) VALUES(:1,:2,:3,200000,2,:4)"}, &[&owner,&reserve_key,&account,&(!legacy).then_some(end)])?;
                    } else {
                        s.execute(&TIER1_RESERVE_CONTRACT, &[&id, &owner, &reserve_key, &end])?;
                    }
                    s.commit()
                })
                .await
                .unwrap();
            if posted {
                let command = MovementCommand {
                    ctx: RequestContext {
                        request_id: new_id(),
                        listener: Listener::Public,
                        human: true,
                        ip: None,
                        region: None,
                        device_id: None,
                    },
                    now: end,
                    amount: match op {
                        "premium" => 40_000,
                        "open" => 200_000,
                        _ => 100,
                    },
                    kind: if credit {
                        MovementKind::Credit
                    } else {
                        MovementKind::Debit
                    },
                    reason: match op {
                        "premium" => MovementReason::InsurancePremium,
                        "open" => MovementReason::LoanDisbursement,
                        "claim" => MovementReason::InsuranceClaimPayout,
                        _ => MovementReason::LoanRepayment,
                    },
                    source_account_no: (!credit).then(|| a.account.clone()),
                    target_account_no: credit.then(|| a.account.clone()),
                    product_domain: domain.into(),
                    product_ref: match op {
                        "open" => format!("INS{}", &derived[..16]),
                        "claim" => format!("CLM{}", &derived[..16]),
                        _ => no.clone(),
                    },
                    idempotency_key: derived.clone(),
                    caller_kind: CallerKind::ProductService,
                    caller_id: caller.into(),
                    print_content: None,
                };
                let token = product_token("tier1-recovery-key", domain, caller);
                assert!(
                    client
                        .post_movement(
                            &command.ctx.request_id,
                            &RequestStats::default(),
                            &command,
                            &token
                        )
                        .await
                        .unwrap()
                        .record
                        .transfer_id
                        .is_some()
                );
            }
            pending.push((
                posted,
                op,
                a.token.clone(),
                match op {
                    "open" => collection.to_owned(),
                    "claim" => format!("{collection}/{no}/claims"),
                    _ => format!("{collection}/{no}/{suffix}"),
                },
                body,
                derived,
                key,
                id,
            ));
        }
        if posted {
            let account = a.account.clone();
            base.state
                .db
                .run(move |s| {
                    s.execute(
                        &SqlStmt {
                            name: "test.tier1_pending_deactivate",
                            sql: "UPDATE account SET status='CLOSED' WHERE account_no=:1",
                        },
                        &[&account],
                    )?;
                    s.commit()
                })
                .await
                .unwrap();
        }
    }
    drop(service);
    let rolled = base.state.clock.advance(1).await.unwrap();
    assert!(business_date(rolled.business_time) > business_date(end));
    let service = tier1_service(&client).await;
    for (posted, op, token, mut path, mut body, derived, key, id) in pending {
        let (status, result) = call(
            &service,
            "POST",
            &path,
            &new_id(),
            Some(&token),
            Some(body.clone()),
        )
        .await;
        assert_eq!(
            status,
            if posted {
                StatusCode::OK
            } else {
                StatusCode::CONFLICT
            },
            "{result}"
        );
        if op == "open" {
            if posted {
                path = format!("{path}/{}/repay", result["contract_no"].as_str().unwrap());
                body = json!({"amount":100});
            } else {
                let (status, result) = call(
                    &service,
                    "POST",
                    &path,
                    &new_id(),
                    Some(&token),
                    Some(body.clone()),
                )
                .await;
                assert_eq!(status, StatusCode::CONFLICT, "{result}");
            }
        }
        let count = i64::from(posted);
        base.state
            .db
            .run(move |s| {
                let postings: i64 = s.query_row(&TIER1_POSTINGS, &[&derived])?;
                assert_eq!(postings, count);
                if op == "open" {
                    let contracts:i64=s.query_row(&SqlStmt{name:"test.open_count",sql:"SELECT COUNT(*) FROM installment_contract WHERE idem_key=:1"}, &[&key])?;
                    assert_eq!(contracts,count);
                    if !posted {
                        let rejected:i64=s.query_row(&SqlStmt{name:"test.open_rejected",sql:"SELECT rejected FROM installment_open_request WHERE idem_key=:1"}, &[&key])?;
                        assert_eq!(rejected,1);
                    }
                } else if matches!(op,"premium"|"claim") {
                    if op == "claim" {
                        let claims:i64=s.query_row(&SqlStmt{name:"test.claim_count",sql:"SELECT COUNT(*) FROM insurance_claim WHERE policy_id=:1 AND idem_key=:2"}, &[&id,&key])?;
                        assert_eq!(claims,count);
                    }
                    let finalized: i64 = s.query_row(&TIER1_POLICY_FINAL, &[&derived])?;
                    assert_eq!(finalized, 1);
                } else {
                    let (transfer, rejected, paid): (Option<i64>, i64, i64) =
                        s.query_row(&TIER1_CONTRACT_FINAL, &[&id, &key])?;
                    assert_eq!(
                        (transfer.is_some(), rejected, paid),
                        (posted, 1 - count, 100 * count)
                    );
                }
                Ok(())
            })
            .await
            .unwrap();
        body["idempotency_key"] = json!(new_id());
        let (status, result) =
            call(&service, "POST", &path, &new_id(), Some(&token), Some(body)).await;
        let expected_followup = if posted {
            StatusCode::CONFLICT
        } else {
            StatusCode::OK
        };
        assert_eq!(status, expected_followup, "{op} posted={posted}: {result}");
    }
    task.abort();
}

#[tokio::test]
async fn linked_product_eligibility_and_completed_replay_after_deactivation() {
    let _clock = CLOCK_TEST.lock().await;
    let api = api().await;
    for insurance in [true, false] {
        for (subtype, account_status) in [
            ("LOAN", "ACTIVE"),
            ("TERM", "ACTIVE"),
            ("DEMAND", "CLOSED"),
            ("DEMAND", "ACTIVE"),
        ] {
            let a = customer(&api, 300_000).await;
            let account = a.account.clone();
            api.state
                .db
                .run(move |s| {
                    s.execute(
                        &SqlStmt {
                            name: "test.linked_eligibility",
                            sql: "UPDATE account SET subtype=:1,status=:2 WHERE account_no=:3",
                        },
                        &[&subtype, &account_status, &account],
                    )?;
                    s.commit()
                })
                .await
                .unwrap();
            let (path, body) = if insurance {
                (
                    "/insurance/v1/policies",
                    json!({
                        "idempotency_key":new_id(),"linked_account_no":a.account,
                        "product_code":"LIFE","monthly_premium":40_000,
                        "coverage_limit":1_000_000,"term_months":12
                    }),
                )
            } else {
                (
                    "/installment/v1/contracts",
                    json!({
                        "idempotency_key":new_id(),"linked_account_no":a.account,
                        "principal":200_000,"installment_count":2
                    }),
                )
            };
            let eligible = subtype == "DEMAND" && account_status == "ACTIVE";
            let (status, response) = call(
                &api.public,
                "POST",
                path,
                &new_id(),
                Some(&a.token),
                Some(body.clone()),
            )
            .await;
            assert_eq!(
                status,
                if eligible {
                    StatusCode::OK
                } else {
                    StatusCode::NOT_FOUND
                },
                "{response}"
            );
            let account = a.account.clone();
            let before: (i64, i64, i64) = api.state.db.run(move |s| {
                s.query_row(&SqlStmt {
                    name: "test.linked_state",
                    sql: "SELECT balance,(SELECT COUNT(*) FROM insurance_policy p WHERE p.customer_id=a.customer_id),(SELECT COUNT(*) FROM installment_contract c WHERE c.customer_id=a.customer_id) FROM account a WHERE account_no=:1",
                }, &[&account])
            }).await.unwrap();
            if !eligible {
                assert_eq!(before, (300_000, 0, 0));
                continue;
            }
            let account = a.account.clone();
            api.state
                .db
                .run(move |s| {
                    s.execute(
                        &SqlStmt {
                            name: "test.linked_deactivate",
                            sql: "UPDATE account SET status='CLOSED' WHERE account_no=:1",
                        },
                        &[&account],
                    )?;
                    s.commit()
                })
                .await
                .unwrap();
            let (status, replay) = call(
                &api.public,
                "POST",
                path,
                &new_id(),
                Some(&a.token),
                Some(body),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{replay}");
            let mut expected = response.clone();
            let mut actual = replay.clone();
            for obj in [&mut expected, &mut actual] {
                if let Some(map) = obj.as_object_mut() {
                    map.remove("api_tran_id");
                    map.remove("api_tran_dtm");
                    map.remove("request_id");
                }
            }
            assert_eq!(expected, actual);
            let account = a.account.clone();
            let after: (i64, i64, i64) = api.state.db.run(move |s| {
                s.query_row(&SqlStmt {
                    name: "test.linked_replay_state",
                    sql: "SELECT balance,(SELECT COUNT(*) FROM insurance_policy p WHERE p.customer_id=a.customer_id),(SELECT COUNT(*) FROM installment_contract c WHERE c.customer_id=a.customer_id) FROM account a WHERE account_no=:1",
                }, &[&account])
            }).await.unwrap();
            assert_eq!(before, after);
        }
    }
}

#[tokio::test]
async fn insurance_enrollment_pending_recovers_after_core_commit_and_deactivation() {
    let _clock = CLOCK_TEST.lock().await;
    if std::env::var("TIER1_ENROLL_RECOVERY_CHILD").is_err() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .env("TIER1_ENROLL_RECOVERY_CHILD", "1")
            .env(
                "SALTATION_CORE_PRODUCT_SIGNING_KEY",
                "tier1-enroll-recovery-key",
            )
            .args([
                "--exact",
                "insurance_enrollment_pending_recovers_after_core_commit_and_deactivation",
                "--nocapture",
            ])
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let mut base = api().await;
    let a = customer(&base, 300_000).await;
    let now = base.state.clock.state().await.unwrap().business_time;
    let account = a.account.clone();
    let owner: i64 = base
        .state
        .db
        .run(move |s| {
            s.query_row(
                &SqlStmt {
                    name: "test.enroll_owner",
                    sql: "SELECT customer_id FROM account WHERE account_no=:1",
                },
                &[&account],
            )
        })
        .await
        .unwrap();
    let key = new_id();
    let derived = hex(&Sha256::digest(
        json!(["insurance", "enroll", owner, key]).to_string(),
    ));
    let policy = format!("POL{}", &derived[..16]);
    let body = json!({
        "idempotency_key":key,"linked_account_no":a.account,
        "product_code":"LIFE","monthly_premium":40_000,
        "coverage_limit":1_000_000,"term_months":12
    });
    let saved_body = json!({"Enroll":body}).to_string();
    let reserve_key = derived.clone();
    let number = policy.clone();
    base.state
        .db
        .run(move |s| {
            s.execute(
                &TIER1_RESERVE_POLICY,
                &[&reserve_key, &number, &saved_body, &now],
            )?;
            s.commit()
        })
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rpc = "tier1-enroll-recovery-rpc";
    let client =
        bank::core_rpc::CoreClient::new(format!("http://{}", listener.local_addr().unwrap()), rpc)
            .unwrap();
    base.state.core_rpc_token = Some(rpc.into());
    let core = bank::core_rpc::router().with_state(base.state.clone());
    let task = tokio::spawn(async move { axum::serve(listener, core).await.unwrap() });
    let command = MovementCommand {
        ctx: RequestContext {
            request_id: new_id(),
            listener: Listener::Public,
            human: true,
            ip: None,
            region: None,
            device_id: None,
        },
        now,
        amount: 40_000,
        kind: MovementKind::Debit,
        reason: MovementReason::InsurancePremium,
        source_account_no: Some(a.account.clone()),
        target_account_no: None,
        product_domain: "insurance".into(),
        product_ref: policy.clone(),
        idempotency_key: derived.clone(),
        caller_kind: CallerKind::ProductService,
        caller_id: "insurance-service".into(),
        print_content: None,
    };
    let token = product_token(
        "tier1-enroll-recovery-key",
        "insurance",
        "insurance-service",
    );
    let posted = client
        .post_movement(
            &command.ctx.request_id,
            &RequestStats::default(),
            &command,
            &token,
        )
        .await
        .unwrap();
    assert!(posted.record.transfer_id.is_some());
    let account = a.account.clone();
    let number = policy.clone();
    base.state
        .db
        .run(move |s| {
            let count: i64 = s.query_row(
                &SqlStmt {
                    name: "test.enroll_not_finalized",
                    sql: "SELECT COUNT(*) FROM insurance_policy WHERE policy_no=:1",
                },
                &[&number],
            )?;
            assert_eq!(count, 0);
            s.execute(
                &SqlStmt {
                    name: "test.enroll_deactivate",
                    sql: "UPDATE account SET status='CLOSED' WHERE account_no=:1",
                },
                &[&account],
            )?;
            s.commit()
        })
        .await
        .unwrap();
    let service = tier1_service(&client).await;
    let mut first: Option<serde_json::Value> = None;
    for _ in 0..2 {
        let (status, response) = call(
            &service,
            "POST",
            "/insurance/v1/policies",
            &new_id(),
            Some(&a.token),
            Some(body.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["policy_no"], policy);
        if let Some(previous) = &first {
            let mut expected = previous.clone();
            let mut actual = response.clone();
            for obj in [&mut expected, &mut actual] {
                if let Some(map) = obj.as_object_mut() {
                    map.remove("api_tran_id");
                    map.remove("api_tran_dtm");
                    map.remove("request_id");
                }
            }
            assert_eq!(expected, actual);
        } else {
            first = Some(response);
        }
    }
    let account = a.account.clone();
    base.state
        .db
        .run(move |s| {
            let balance: i64 = s.query_row(
                &SqlStmt {
                    name: "test.enroll_recovered_balance",
                    sql: "SELECT balance FROM account WHERE account_no=:1",
                },
                &[&account],
            )?;
            assert_eq!(balance, 260_000);
            let count: i64 = s.query_row(
                &SqlStmt {
                    name: "test.enroll_final_policy",
                    sql: "SELECT COUNT(*) FROM insurance_policy WHERE policy_no=:1",
                },
                &[&policy],
            )?;
            assert_eq!(count, 1);
            let finalized: i64 = s.query_row(&TIER1_POLICY_FINAL, &[&derived])?;
            assert_eq!(finalized, 1);
            let postings: i64 = s.query_row(&TIER1_POSTINGS, &[&derived])?;
            assert_eq!(postings, 1);
            Ok(())
        })
        .await
        .unwrap();
    task.abort();
}

async fn response_loss_proxy(core: String) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let partitioned = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let router = axum::Router::new().fallback(move |request: axum::extract::Request| {
        let core = core.clone();
        let partitioned = partitioned.clone();
        async move {
            let (parts, body) = request.into_parts();
            if partitioned.load(std::sync::atomic::Ordering::SeqCst) {
                let mut response = axum::http::Response::new(axum::body::Body::empty());
                *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
                return response;
            }
            let movement = parts.method == axum::http::Method::POST
                && parts.uri.path() == "/core/v1/movements";
            let body = axum::body::to_bytes(body, 1_048_576).await.unwrap();
            let response = reqwest::Client::new()
                .request(parts.method, format!("{core}{}", parts.uri))
                .headers(parts.headers)
                .body(body)
                .send()
                .await
                .unwrap();
            let status = response.status();
            let headers = response.headers().clone();
            let body = response.bytes().await.unwrap();
            if movement && !partitioned.swap(true, std::sync::atomic::Ordering::SeqCst) {
                assert!(status.is_success(), "Core must commit before response loss");
                // Panic only the connection task, after consuming Core's committed response.
                // Axum drops this HTTP connection without delivering the response to Service,
                // and subsequent lookup probes from this Service instance see 503 until restart.
                panic!("injected loss of committed Core movement response");
            }
            let mut response = axum::http::Response::new(axum::body::Body::from(body));
            *response.status_mut() = status;
            *response.headers_mut() = headers;
            response
        }
    });
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (address, task)
}

#[tokio::test]
async fn insurance_real_rpc_response_loss_recovers_after_service_restart() {
    let _clock = CLOCK_TEST.lock().await;
    if std::env::var("insurance_real_rpc_response_loss_recovers_after_service_restart_CHILD")
        .is_err()
    {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .env(
                "insurance_real_rpc_response_loss_recovers_after_service_restart_CHILD",
                "1",
            )
            .env("SALTATION_CORE_PRODUCT_SIGNING_KEY", "response-loss-key")
            .args([
                "--exact",
                "insurance_real_rpc_response_loss_recovers_after_service_restart",
                "--nocapture",
            ])
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    for operator_recovery in [false, true] {
        let mut base = api().await;
        let a = customer(&base, 300_000).await;
        base.state.core_rpc_token = Some("response-loss-rpc".into());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let core_url = format!("http://{}", listener.local_addr().unwrap());
        let core = bank::core_rpc::router().with_state(base.state.clone());
        let core_task = tokio::spawn(async move { axum::serve(listener, core).await.unwrap() });
        let (proxy_url, proxy_task) = response_loss_proxy(core_url.clone()).await;
        let client = bank::core_rpc::CoreClient::new(proxy_url, "response-loss-rpc").unwrap();
        let service = tier1_service(&client).await;
        let body = json!({"idempotency_key":new_id(),"linked_account_no":a.account,"product_code":"LIFE","monthly_premium":40_000,"coverage_limit":1_000_000,"term_months":12});
        let (status, failed) = network_call(
            &service,
            "POST",
            "/insurance/v1/policies",
            &new_id(),
            Some(&a.token),
            Some(body.clone()),
        )
        .await;
        assert!(status.is_server_error(), "{status}: {failed}");
        drop(service);
        let (status, pending) = network_call(
            &base.public,
            "GET",
            "/mydata/v1/accounts",
            &new_id(),
            Some(&a.token),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{pending}");
        assert!(pending["insurances"].as_array().unwrap().is_empty());
        let demand = pending["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["account_no"] == a.account)
            .unwrap();
        assert_eq!(demand["balance_amt"], 260_000);
        let client = bank::core_rpc::CoreClient::new(core_url, "response-loss-rpc").unwrap();
        let service = tier1_service(&client).await;
        let filter = format!("%{}%", body["idempotency_key"].as_str().unwrap());
        let operation_key: String = base.state.db.run(move |s| s.query_row(&SqlStmt {
        name: "test.response_loss_pending_key",
        sql: "SELECT operation_key FROM insurance_operation WHERE request_body LIKE :1 AND result IS NULL AND policy_lock IS NOT NULL",
    }, &[&filter])).await.unwrap();
        let reference = hex(&Sha256::digest(format!(
            "pending:insurance:{operation_key}"
        )));
        let operator = service.clone().layer(axum::middleware::from_fn(
            |mut req: axum::extract::Request, next: axum::middleware::Next| async move {
                req.headers_mut()
                    .insert("x-internal-token", "internal-test".parse().unwrap());
                next.run(req).await
            },
        ));
        let inspect_path = "/internal/v1/product-operations/pending";
        let reconcile_path = "/internal/v1/product-operations/reconcile";
        let (status, denied) =
            network_call(&service, "GET", inspect_path, &new_id(), None, None).await;
        assert!(
            status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN,
            "{status}: {denied}"
        );
        let (status, inspection) =
            network_call(&operator, "GET", inspect_path, &new_id(), None, None).await;
        assert_eq!(status, StatusCode::OK, "{inspection}");
        let entry = inspection["operations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["reference"] == reference)
            .unwrap();
        assert_eq!(entry["domain"], "insurance");
        assert!(entry["age_seconds"].as_i64().unwrap() >= 0);
        assert!(entry["decided_at"].is_string());
        assert_eq!(entry.as_object().unwrap().len(), 4);
        assert!(!entry.to_string().contains(&operation_key));
        assert!(!entry.to_string().contains(&a.account));
        let reconciliation = json!({"domain":"insurance","reference":reference});
        let (status, denied) = network_call(
            &service,
            "POST",
            reconcile_path,
            &new_id(),
            None,
            Some(reconciliation.clone()),
        )
        .await;
        assert!(
            status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN,
            "{status}: {denied}"
        );
        if operator_recovery {
            for field in ["amount", "linked_account_no"] {
                let mut replacement = reconciliation.clone();
                replacement[field] = json!("replacement");
                let (status, rejected) = network_call(
                    &operator,
                    "POST",
                    reconcile_path,
                    &new_id(),
                    None,
                    Some(replacement),
                )
                .await;
                assert!(status.is_client_error(), "{status}: {rejected}");
            }
            let (status, reconciled) = network_call(
                &operator,
                "POST",
                reconcile_path,
                &new_id(),
                None,
                Some(reconciliation),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{reconciled}");
            let (status, visible) = network_call(
                &service,
                "GET",
                "/mydata/v1/accounts",
                &new_id(),
                Some(&a.token),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{visible}");
            assert_eq!(visible["insurances"].as_array().unwrap().len(), 1);
        }

        let (status, recovered) = network_call(
            &service,
            "POST",
            "/insurance/v1/policies",
            &new_id(),
            Some(&a.token),
            Some(body.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{recovered}");
        let (status, replay) = network_call(
            &service,
            "POST",
            "/insurance/v1/policies",
            &new_id(),
            Some(&a.token),
            Some(body.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{replay}");
        let mut expected = recovered.clone();
        let mut actual = replay.clone();
        for body in [&mut expected, &mut actual] {
            if let Some(map) = body.as_object_mut() {
                map.remove("api_tran_id");
                map.remove("api_tran_dtm");
                map.remove("request_id");
            }
        }
        assert_eq!(expected, actual);
        let (status, settled) = network_call(
            &service,
            "GET",
            "/mydata/v1/accounts",
            &new_id(),
            Some(&a.token),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{settled}");
        assert_eq!(settled["insurances"].as_array().unwrap().len(), 1);
        assert_eq!(
            settled["insurances"][0]["policy_no"],
            recovered["policy_no"]
        );
        let demand = settled["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["account_no"] == a.account)
            .unwrap();
        assert_eq!(demand["balance_amt"], 260_000);
        let policy_no = recovered["policy_no"].as_str().unwrap().to_owned();
        let product: (String, i64, i64) = base.state.db.run(move |s| s.query_row(&SqlStmt {
            name: "test.response_loss_policy_state",
            sql: "SELECT p.status, (SELECT SUM(b.amount) FROM insurance_premium_bill b WHERE b.policy_id=p.policy_id AND b.status='PAID'), (SELECT COUNT(*) FROM insurance_premium_bill b WHERE b.policy_id=p.policy_id AND b.status='DUE') FROM insurance_policy p WHERE p.policy_no=:1",
        }, &[&policy_no])).await.unwrap();
        assert_eq!(product, ("ACTIVE".into(), 40_000, 1));
        let number = format!("%{}%", body["idempotency_key"].as_str().unwrap());
        let finished: i64 = base.state.db.run(move |s| s.query_row(&SqlStmt {
        name: "test.response_loss_finished",
        sql: "SELECT COUNT(*) FROM insurance_operation WHERE request_body LIKE :1 AND result IS NOT NULL AND policy_lock IS NULL",
    }, &[&number])).await.unwrap();
        assert_eq!(finished, 1);

        let (status, inspection) =
            network_call(&operator, "GET", inspect_path, &new_id(), None, None).await;
        assert_eq!(status, StatusCode::OK, "{inspection}");
        assert!(
            !inspection["operations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["reference"] == reference)
        );
        let counts: (i64, i64, i64) = base.state.db.run(move |s| s.query_row(&SqlStmt {
        name: "test.response_loss_exact_effects",
        sql: "SELECT (SELECT COUNT(*) FROM transaction_request r WHERE r.idem_key=o.operation_key), (SELECT COUNT(*) FROM transfer t JOIN transaction_request r ON r.request_id=t.request_id WHERE r.idem_key=o.operation_key), (SELECT COUNT(*) FROM insurance_premium_bill p WHERE p.idem_key=o.operation_key) FROM insurance_operation o WHERE o.operation_key=:1",
    }, &[&operation_key])).await.unwrap();
        assert_eq!(counts, (1, 1, 1));
        proxy_task.abort();
        core_task.abort();
    }
}

async fn network_call(
    router: &axum::Router,
    method: &str,
    path: &str,
    request_id: &str,
    bearer: Option<&str>,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = router.clone();
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut request = reqwest::Client::new()
        .request(method.parse().unwrap(), format!("http://{address}{path}"))
        .header("x-request-id", request_id);
    if let Some(token) = bearer {
        request = request.bearer_auth(token);
    }
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.unwrap();
    let status = response.status();
    let bytes = response.bytes().await.unwrap();
    let body = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or_else(|_| {
            serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())
        })
    };
    task.abort();
    (status, body)
}
