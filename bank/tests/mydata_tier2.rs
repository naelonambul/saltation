#![forbid(unsafe_code)]

mod common;

use axum::http::StatusCode;
use bank::core_rpc::movements::{CallerKind, MovementCommand, MovementKind, MovementReason};
use bank::core_rpc::product_token;
use bank::features::savings::SavingsMissedJob;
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
async fn mydata_tier2_end_to_end() {
    let _clock = CLOCK_TEST.lock().await;
    let api = api().await;
    let a = customer(&api, 2_000_000).await;
    let b = customer(&api, 200_000).await;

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
    let contract: serde_json::Value =
        serde_yaml::from_str(include_str!("../../contracts/openapi/mydata.yaml")).unwrap();
    let declared = contract
        .pointer("/paths/~1mydata~1v1~1institutions/get/responses/200/content/application~1json/schema/properties/services/items/enum")
        .unwrap();
    assert_eq!(
        declared,
        &json!([
            "DEMAND",
            "TERM",
            "LOAN",
            "INSTALLMENT",
            "INSURANCE",
            "SAVINGS",
            "INVESTMENT",
            "PENSION"
        ])
    );
    assert_eq!(&inst["services"], declared);

    let sav_key = format!("sav-open-{}", new_id());
    let sav_body = json!({
        "idempotency_key": sav_key,
        "linked_account_no": a.account,
        "monthly_amount": 100_000,
        "term_months": 3
    });
    let (status, sav_open) = call(
        &api.public,
        "POST",
        "/savings/v1/plans",
        &new_id(),
        Some(&a.token),
        Some(sav_body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sav_open}");
    let plan_no = sav_open["plan_no"].as_str().unwrap().to_owned();

    let (status, sav_replay) = call(
        &api.public,
        "POST",
        "/savings/v1/plans",
        &new_id(),
        Some(&a.token),
        Some(sav_body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sav_replay}");
    assert_eq!(sav_replay["plan_no"], plan_no);

    let (status, sav_conflict) = call(
        &api.public,
        "POST",
        "/savings/v1/plans",
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": sav_key,
            "linked_account_no": a.account,
            "monthly_amount": 200_000,
            "term_months": 3
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{sav_conflict}");

    let now = api.state.clock.state().await.unwrap().business_time;
    let future_date = business_date(now)
        .checked_add_months(chrono::Months::new(2))
        .unwrap();
    SavingsMissedJob
        .run(&api.state.db, future_date, now)
        .await
        .expect("savings missed rollover");

    let (status, sav_detail) = call(
        &api.public,
        "GET",
        &format!("/savings/v1/plans/{plan_no}"),
        &new_id(),
        Some(&a.token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sav_detail}");
    let schedules = sav_detail["schedules"].as_array().unwrap();
    assert_eq!(schedules.len(), 3);
    assert_eq!(schedules[0]["status"], "PAID");
    assert_eq!(schedules[1]["status"], "MISSED");

    let (status, contrib2) = call(
        &api.public,
        "POST",
        &format!("/savings/v1/plans/{plan_no}/contribute"),
        &new_id(),
        Some(&a.token),
        Some(json!({"idempotency_key": format!("sav-c2-{}", new_id())})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{contrib2}");
    assert_eq!(contrib2["seq"], 2);
    assert_eq!(contrib2["total_paid_amount"], 200_000);

    let (status, contrib3) = call(
        &api.public,
        "POST",
        &format!("/savings/v1/plans/{plan_no}/contribute"),
        &new_id(),
        Some(&a.token),
        Some(json!({"idempotency_key": format!("sav-c3-{}", new_id())})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{contrib3}");
    assert_eq!(contrib3["seq"], 3);
    assert_eq!(contrib3["status"], "MATURED");
    assert_eq!(contrib3["total_paid_amount"], 300_000);

    let (status, inv_open) = call(
        &api.public,
        "POST",
        "/investment/v1/accounts",
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": format!("inv-open-{}", new_id()),
            "linked_account_no": a.account,
            "initial_deposit": 500_000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{inv_open}");
    let inv_no = inv_open["inv_account_no"].as_str().unwrap().to_owned();
    assert_eq!(inv_open["cash_balance"], 500_000);

    let (status, buy1) = call(
        &api.public,
        "POST",
        &format!("/investment/v1/accounts/{inv_no}/trades"),
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": format!("inv-buy1-{}", new_id()),
            "side": "BUY",
            "symbol_code": "KR001",
            "symbol_name": "살테이션전자",
            "quantity": 10,
            "unit_price": 20_000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{buy1}");
    assert_eq!(buy1["gross_amount"], 200_000);
    assert_eq!(buy1["cash_balance_after"], 300_000);

    let (status, sell1) = call(
        &api.public,
        "POST",
        &format!("/investment/v1/accounts/{inv_no}/trades"),
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": format!("inv-sell1-{}", new_id()),
            "side": "SELL",
            "symbol_code": "KR001",
            "symbol_name": "살테이션전자",
            "quantity": 4,
            "unit_price": 25_000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sell1}");
    assert_eq!(sell1["gross_amount"], 100_000);
    assert_eq!(sell1["cash_balance_after"], 400_000);

    let (status, buy_odd1) = call(
        &api.public,
        "POST",
        &format!("/investment/v1/accounts/{inv_no}/trades"),
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": format!("inv-odd1-{}", new_id()),
            "side": "BUY",
            "symbol_code": "KR002",
            "symbol_name": "정수주식",
            "quantity": 2,
            "unit_price": 1
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{buy_odd1}");
    let (status, buy_odd2) = call(
        &api.public,
        "POST",
        &format!("/investment/v1/accounts/{inv_no}/trades"),
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": format!("inv-odd2-{}", new_id()),
            "side": "BUY",
            "symbol_code": "KR002",
            "symbol_name": "정수주식",
            "quantity": 1,
            "unit_price": 3
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{buy_odd2}");
    let (status, sell_odd1) = call(
        &api.public,
        "POST",
        &format!("/investment/v1/accounts/{inv_no}/trades"),
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": format!("inv-odd-s1-{}", new_id()),
            "side": "SELL",
            "symbol_code": "KR002",
            "symbol_name": "정수주식",
            "quantity": 1,
            "unit_price": 2
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sell_odd1}");
    let (status, inv_mid) = call(
        &api.public,
        "GET",
        &format!("/investment/v1/accounts/{inv_no}"),
        &new_id(),
        Some(&a.token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{inv_mid}");
    let odd_holding = inv_mid["holdings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["symbol_code"] == "KR002")
        .unwrap();
    assert_eq!(odd_holding["quantity"], 2);
    assert_eq!(odd_holding["cost_basis"], 3);
    assert_eq!(odd_holding["avg_unit_price"], 1);
    let (status, sell_odd2) = call(
        &api.public,
        "POST",
        &format!("/investment/v1/accounts/{inv_no}/trades"),
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": format!("inv-odd-s2-{}", new_id()),
            "side": "SELL",
            "symbol_code": "KR002",
            "symbol_name": "정수주식",
            "quantity": 2,
            "unit_price": 2
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sell_odd2}");
    let (status, inv_after) = call(
        &api.public,
        "GET",
        &format!("/investment/v1/accounts/{inv_no}"),
        &new_id(),
        Some(&a.token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{inv_after}");
    let odd_zero = inv_after["holdings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["symbol_code"] == "KR002")
        .unwrap();
    assert_eq!(odd_zero["quantity"], 0);
    assert_eq!(odd_zero["cost_basis"], 0);
    assert_eq!(odd_zero["avg_unit_price"], 0);

    for (symbol, quantity) in [("NEVERHELD", 1), ("KR002", 1), ("KR001", 7)] {
        let transactions_path = format!("/mydata/v1/accounts/{}/transactions", a.account);
        let (status, transactions_before) = call(
            &api.public,
            "GET",
            &transactions_path,
            &new_id(),
            Some(&a.token),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{transactions_before}");
        let (status, rejected) = call(
            &api.public,
            "POST",
            &format!("/investment/v1/accounts/{inv_no}/trades"),
            &new_id(),
            Some(&a.token),
            Some(json!({
                "idempotency_key": format!("inv-invalid-sell-{}", new_id()),
                "side": "SELL",
                "symbol_code": symbol,
                "symbol_name": "Invalid sale",
                "quantity": quantity,
                "unit_price": 2
            })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{symbol}: {rejected}");
        let (status, unchanged) = call(
            &api.public,
            "GET",
            &format!("/investment/v1/accounts/{inv_no}"),
            &new_id(),
            Some(&a.token),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{unchanged}");
        for field in ["cash_balance", "holdings", "trades", "total_valuation"] {
            assert_eq!(unchanged[field], inv_after[field], "{symbol}: {field}");
        }
        let (status, transactions_after) = call(
            &api.public,
            "GET",
            &transactions_path,
            &new_id(),
            Some(&a.token),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{transactions_after}");
        assert_eq!(
            transactions_after["transactions"], transactions_before["transactions"],
            "{symbol}"
        );
    }

    let (status, inv_withdraw) = call(
        &api.public,
        "POST",
        &format!("/investment/v1/accounts/{inv_no}/withdraw"),
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": format!("inv-wd-{}", new_id()),
            "amount": 100_000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{inv_withdraw}");

    let (status, auto_missing_vehicle) = call(
        &api.public,
        "POST",
        "/insurance/v1/policies",
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": format!("auto-bad-{}", new_id()),
            "linked_account_no": a.account,
            "product_code": "AUTO",
            "monthly_premium": 50_000,
            "coverage_limit": 10_000_000,
            "term_months": 12
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{auto_missing_vehicle}");

    let (status, auto_ok) = call(
        &api.public,
        "POST",
        "/insurance/v1/policies",
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": format!("auto-ok-{}", new_id()),
            "linked_account_no": a.account,
            "product_code": "AUTO",
            "monthly_premium": 50_000,
            "coverage_limit": 10_000_000,
            "term_months": 12,
            "insured_parties": [
                {"insured_name": "홍길동", "relation_code": "SELF", "vehicle_no": "12가3456"},
                {"insured_name": "김영희", "relation_code": "SPOUSE"}
            ]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{auto_ok}");
    let auto_pol = auto_ok["policy_no"].as_str().unwrap().to_owned();

    let (status, auto_detail) = call(
        &api.public,
        "GET",
        &format!("/insurance/v1/policies/{auto_pol}"),
        &new_id(),
        Some(&a.token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{auto_detail}");
    let parties = auto_detail["insured_parties"].as_array().unwrap();
    assert_eq!(parties.len(), 2);
    assert_eq!(parties[0]["vehicle_no"], "12가3456");

    let (status, pen_open) = call(
        &api.public,
        "POST",
        "/pension/v1/accounts",
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": format!("pen-open-{}", new_id()),
            "linked_account_no": a.account,
            "pension_type": "IRP",
            "initial_contribution": 200_000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{pen_open}");
    let pen_no = pen_open["pension_no"].as_str().unwrap().to_owned();

    let (status, pen_contrib) = call(
        &api.public,
        "POST",
        &format!("/pension/v1/accounts/{pen_no}/contribute"),
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": format!("pen-c-{}", new_id()),
            "amount": 100_000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{pen_contrib}");

    let (status, pen_payout) = call(
        &api.public,
        "POST",
        &format!("/pension/v1/accounts/{pen_no}/withdraw"),
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": format!("pen-p-{}", new_id()),
            "tx_type": "PAYOUT",
            "amount": 50_000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{pen_payout}");

    let (status, mydata) = call(
        &api.public,
        "GET",
        "/mydata/v1/accounts",
        &new_id(),
        Some(&a.token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{mydata}");
    let sav_row = mydata["savings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["plan_no"] == plan_no)
        .unwrap();
    assert_eq!(sav_row["balance_amt"], 300_000);
    assert_eq!(sav_row["withdrawable_amt"], 0);

    let inv_row = mydata["investments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["inv_account_no"] == inv_no)
        .unwrap();
    assert_eq!(inv_row["cash_balance"], 300_001);
    assert_eq!(inv_row["holdings_value"], 150_000);
    assert_eq!(inv_row["balance_amt"], 450_001);
    assert_eq!(inv_row["withdrawable_amt"], 0);

    let pen_row = mydata["pensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["pension_no"] == pen_no)
        .unwrap();
    assert_eq!(pen_row["balance_amt"], 250_000);
    assert_eq!(pen_row["total_contributed"], 300_000);
    assert_eq!(pen_row["total_received"], 50_000);
    assert_eq!(pen_row["withdrawable_amt"], 0);

    let (status, sav_close) = call(
        &api.public,
        "POST",
        &format!("/savings/v1/plans/{plan_no}/close"),
        &new_id(),
        Some(&a.token),
        Some(json!({"idempotency_key": format!("sav-close-{}", new_id())})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sav_close}");
    assert_eq!(sav_close["status"], "CLOSED");
    assert_eq!(sav_close["payout_amount"], 300_000);

    let (status, other_plan) = call(
        &api.public,
        "GET",
        &format!("/savings/v1/plans/{plan_no}"),
        &new_id(),
        Some(&b.token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{other_plan}");

    let big = customer(&api, 70_000_000).await;
    let (status, big_pen) = call(
        &api.public,
        "POST",
        "/pension/v1/accounts",
        &new_id(),
        Some(&big.token),
        Some(json!({
            "idempotency_key": format!("big-pen-open-{}", new_id()),
            "linked_account_no": big.account,
            "pension_type": "IRP",
            "initial_contribution": 50_000_000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{big_pen}");
    let big_pen_no = big_pen["pension_no"].as_str().unwrap().to_owned();
    let (status, big_contrib) = call(
        &api.public,
        "POST",
        &format!("/pension/v1/accounts/{big_pen_no}/contribute"),
        &new_id(),
        Some(&big.token),
        Some(json!({
            "idempotency_key": format!("big-pen-c-{}", new_id()),
            "amount": 10_000_000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{big_contrib}");
    let (status, big_wd) = call(
        &api.public,
        "POST",
        &format!("/pension/v1/accounts/{big_pen_no}/withdraw"),
        &new_id(),
        Some(&big.token),
        Some(json!({
            "idempotency_key": format!("big-pen-wd-{}", new_id()),
            "tx_type": "WITHDRAWAL",
            "amount": 60_000_000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{big_wd}");
    assert_eq!(big_wd["balance"], 0);
}

#[tokio::test]
async fn mydata_tier2_split_service_and_core_http_movements() {
    let _clock = CLOCK_TEST.lock().await;
    if std::env::var("SALTATION_CORE_PRODUCT_SIGNING_KEY")
        .ok()
        .is_none_or(|v| v.trim().is_empty())
    {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .env(
                "SALTATION_CORE_PRODUCT_SIGNING_KEY",
                "tier2-product-signing-key",
            )
            .args([
                "--exact",
                "mydata_tier2_split_service_and_core_http_movements",
                "--nocapture",
            ])
            .status()
            .expect("spawn isolated split-core test");
        assert!(status.success(), "isolated split-core test failed");
        return;
    }
    let base = api().await;
    let a = customer(&base, 1_000_000).await;
    let rpc_token = "tier2-core-rpc-token";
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

    let core_client =
        bank::core_rpc::CoreClient::new(format!("http://{core_addr}"), rpc_token).unwrap();
    let mut service_state = base.state.clone();
    service_state.core_target = bank::app::CoreTarget::Remote(core_client.clone());
    let service_router = bank::app::service_router(service_state);

    let (status, sav) = call(
        &service_router,
        "POST",
        "/savings/v1/plans",
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": format!("split-sav-{}", new_id()),
            "linked_account_no": a.account,
            "monthly_amount": 100_000,
            "term_months": 3
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sav}");
    let split_plan_no = sav["plan_no"].as_str().unwrap().to_owned();

    let retry_contrib_key = format!("split-sav-retry-{}", new_id());
    let customer_id: i64 = base
        .state
        .db
        .run({
            let acct = a.account.clone();
            move |s| {
                s.query_row(
                    &bank::shared::db::SqlStmt {
                        name: "test.account_customer_id",
                        sql: "SELECT customer_id FROM account WHERE account_no = :1",
                    },
                    &[&acct],
                )
            }
        })
        .await
        .unwrap();
    let derived_core_key = hex(&Sha256::digest(
        json!([
            "savings",
            "contribute",
            customer_id,
            split_plan_no,
            retry_contrib_key
        ])
        .to_string(),
    ));
    let now = base.state.clock.state().await.unwrap().business_time;
    let pre_cmd = MovementCommand {
        ctx: RequestContext {
            request_id: new_id(),
            listener: Listener::Public,
            human: true,
            ip: None,
            region: None,
            device_id: None,
        },
        now,
        kind: MovementKind::Debit,
        amount: 100_000,
        source_account_no: Some(a.account.clone()),
        target_account_no: None,
        reason: MovementReason::SavingsContribution,
        product_domain: "savings".into(),
        product_ref: split_plan_no.clone(),
        idempotency_key: derived_core_key,
        caller_kind: CallerKind::ProductService,
        caller_id: "savings".into(),
        print_content: None,
    };
    let signing_key = std::env::var("SALTATION_CORE_PRODUCT_SIGNING_KEY").unwrap();
    let token = product_token(&signing_key, "savings", "savings");
    let pre_res = core_client
        .post_movement(
            &pre_cmd.ctx.request_id,
            &RequestStats::default(),
            &pre_cmd,
            &token,
        )
        .await
        .expect("pre-commit core movement");
    assert!(!pre_res.replayed);

    let (status, recovered) = call(
        &service_router,
        "POST",
        &format!("/savings/v1/plans/{split_plan_no}/contribute"),
        &new_id(),
        Some(&a.token),
        Some(json!({"idempotency_key": retry_contrib_key})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{recovered}");
    assert_eq!(recovered["seq"], 2);
    assert_eq!(recovered["total_paid_amount"], 200_000);

    let (status, inv) = call(
        &service_router,
        "POST",
        "/investment/v1/accounts",
        &new_id(),
        Some(&a.token),
        Some(json!({
            "idempotency_key": format!("split-inv-{}", new_id()),
            "linked_account_no": a.account,
            "initial_deposit": 200_000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{inv}");

    let pen_key = format!("split-pen-{}", new_id());
    let pen_body = json!({
        "idempotency_key": pen_key,
        "linked_account_no": a.account,
        "pension_type": "PERSONAL",
        "initial_contribution": 150_000
    });
    let (req1, req2) = (new_id(), new_id());
    let ((s1, r1), (s2, r2)) = tokio::join!(
        call(
            &service_router,
            "POST",
            "/pension/v1/accounts",
            &req1,
            Some(&a.token),
            Some(pen_body.clone()),
        ),
        call(
            &service_router,
            "POST",
            "/pension/v1/accounts",
            &req2,
            Some(&a.token),
            Some(pen_body),
        ),
    );
    assert!(
        s1 == StatusCode::OK || s2 == StatusCode::OK,
        "expected at least one OK: ({s1}, {r1}) / ({s2}, {r2})"
    );
    assert!(
        matches!(s1, StatusCode::OK | StatusCode::CONFLICT)
            && matches!(s2, StatusCode::OK | StatusCode::CONFLICT),
        "unexpected concurrent status: ({s1}, {r1}) / ({s2}, {r2})"
    );

    let (status, summary) = call(
        &service_router,
        "GET",
        "/mydata/v1/accounts",
        &new_id(),
        Some(&a.token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    let demand = summary["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["account_no"] == a.account)
        .unwrap();
    assert_eq!(demand["balance_amt"], 450_000);
    core_task.abort();
}

const PENSION_CLOCK_SNAPSHOT: SqlStmt = SqlStmt {
    name: "test.pension_clock_snapshot",
    sql: "SELECT business_time, TO_CHAR(rolled_through,'YYYY-MM-DD'), last_advanced_at FROM sim_clock WHERE id='X'",
};

const RESTORE_PENSION_CLOCK: SqlStmt = SqlStmt {
    name: "test.restore_pension_clock",
    sql: "UPDATE sim_clock SET business_time=:1, rolled_through=TO_DATE(:2,'YYYY-MM-DD'), last_advanced_at=:3 WHERE id='X'",
};

const PENSION_OWNER: SqlStmt = SqlStmt {
    name: "test.pension_owner",
    sql: "SELECT customer_id FROM account WHERE account_no=:1",
};

const RESERVE_PENSION: SqlStmt = SqlStmt {
    name: "test.reserve_pension",
    sql: "INSERT INTO pension_operation(operation_key,pension_lock,request_body,decided_at) VALUES(:1,:2,:3,:4)",
};

const PENSION_RECOVERY_EFFECTS: SqlStmt = SqlStmt {
    name: "test.pension_recovery_effects",
    sql: "SELECT (SELECT COUNT(*) FROM transfer t JOIN transaction_request r ON r.request_id=t.request_id WHERE r.idem_key=o.operation_key), (SELECT COUNT(*) FROM pension_transaction p WHERE p.idem_key=o.operation_key), o.result FROM pension_operation o WHERE o.operation_key=:1 AND o.pension_lock IS NULL",
};

async fn recovery_service(client: &bank::core_rpc::CoreClient) -> axum::Router {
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
async fn pension_rollover_recovery_split_core() {
    let _clock = CLOCK_TEST.lock().await;
    let mut base = api().await;
    let state = base.state.clock.state().await.unwrap();
    if state.mode == bank::shared::clock::ClockMode::Live {
        assert_eq!(
            std::env::var("SALTATION_TEST_EXPECT_LIVE").as_deref(),
            Ok("1")
        );
        return;
    }
    if std::env::var("PENSION_RECOVERY_CHILD").is_err() {
        let (time, rolled, advanced): (DateTime<FixedOffset>, String, DateTime<FixedOffset>) = base
            .state
            .db
            .run(|s| s.query_row(&PENSION_CLOCK_SNAPSHOT, &[]))
            .await
            .unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .env("PENSION_RECOVERY_CHILD", "1")
            .env("SALTATION_CORE_PRODUCT_SIGNING_KEY", "pension-recovery-key")
            .args([
                "--exact",
                "pension_rollover_recovery_split_core",
                "--nocapture",
            ])
            .status();
        base.state
            .db
            .run(move |s| {
                s.execute(&RESTORE_PENSION_CLOCK, &[&time, &rolled, &advanced])?;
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
    let rpc = "pension-recovery-rpc";
    let client =
        bank::core_rpc::CoreClient::new(format!("http://{}", listener.local_addr().unwrap()), rpc)
            .unwrap();
    base.state.core_rpc_token = Some(rpc.into());
    let core = bank::core_rpc::router().with_state(base.state.clone());
    let task = tokio::spawn(async move { axum::serve(listener, core).await.unwrap() });
    let mut service = recovery_service(&client).await;
    let decided = end;
    let mut pending = Vec::new();
    for scenario in ["same-day", "posted", "unposted"] {
        let a = customer(&base, 2_000_000).await;
        let account = a.account.clone();
        let owner: i64 = base
            .state
            .db
            .run(move |s| s.query_row(&PENSION_OWNER, &[&account]))
            .await
            .unwrap();
        let open = json!({
            "idempotency_key": new_id(),
            "linked_account_no": a.account,
            "pension_type": "IRP",
            "initial_contribution": 500_000
        });
        let (status, account) = call(
            &service,
            "POST",
            "/pension/v1/accounts",
            &new_id(),
            Some(&a.token),
            Some(open),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{account}");
        let no = account["pension_no"].as_str().unwrap().to_owned();
        let path = format!("/pension/v1/accounts/{no}/contribute");
        let key = new_id();
        let body = json!({"idempotency_key":key,"amount":100});
        let derived = hex(&Sha256::digest(
            json!(["pension", "contribute", owner, no, key]).to_string(),
        ));
        let reserve = (
            derived.clone(),
            no.clone(),
            json!({"Contribute":body}).to_string(),
        );
        base.state
            .db
            .run(move |s| {
                s.execute(
                    &RESERVE_PENSION,
                    &[&reserve.0, &reserve.1, &reserve.2, &decided],
                )?;
                s.commit()
            })
            .await
            .unwrap();
        if scenario != "unposted" {
            let command = MovementCommand {
                ctx: RequestContext {
                    request_id: new_id(),
                    listener: Listener::Public,
                    human: true,
                    ip: None,
                    region: None,
                    device_id: None,
                },
                now: decided,
                amount: 100,
                kind: MovementKind::Debit,
                reason: MovementReason::PensionContribution,
                source_account_no: Some(a.account.clone()),
                target_account_no: None,
                product_domain: "pension".into(),
                product_ref: no.clone(),
                idempotency_key: derived.clone(),
                caller_kind: CallerKind::ProductService,
                caller_id: "pension".into(),
                print_content: None,
            };
            let token = product_token("pension-recovery-key", "pension", "pension");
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
        if scenario == "same-day" {
            for conflict in [
                json!({"idempotency_key":key,"amount":101}),
                json!({"idempotency_key":new_id(),"amount":100}),
            ] {
                assert_eq!(
                    call(
                        &service,
                        "POST",
                        &path,
                        &new_id(),
                        Some(&a.token),
                        Some(conflict)
                    )
                    .await
                    .0,
                    StatusCode::CONFLICT
                );
            }
        }
        pending.push((scenario, a.token, path, body, derived));
    }
    for (scenario, token, path, body, derived) in pending {
        if scenario == "posted" {
            drop(service);
            assert!(
                base.state.clock.advance(1).await.unwrap().rolled_through >= business_date(decided)
            );
            service = recovery_service(&client).await;
        }
        let retry_id = new_id();
        let (status, result) =
            call(&service, "POST", &path, &retry_id, Some(&token), Some(body)).await;
        let rejected = scenario == "unposted";
        let expected = i64::from(!rejected);
        let (postings, tx, saved): (i64, i64, String) = base
            .state
            .db
            .run(move |s| s.query_row(&PENSION_RECOVERY_EFFECTS, &[&derived]))
            .await
            .unwrap();
        assert_eq!((postings, tx), (expected, expected));
        let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
        let mut balance = 500_000;
        if rejected {
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(saved, json!({"movement_rejected":true}));
        } else {
            assert_eq!(status, StatusCode::OK, "{result}");
            assert_eq!(result, saved);
            assert_eq!(result["request_id"], retry_id);
            assert!(
                result["api_tran_id"]
                    .as_str()
                    .unwrap()
                    .parse::<ulid::Ulid>()
                    .is_ok()
            );
            assert_eq!(result["rsp_code"], "A0000");
            assert_eq!(
                result["api_tran_dtm"],
                decided.format("%Y%m%d%H%M%S%3f").to_string()
            );
            balance += 100;
            assert_eq!(result["balance"], balance);
        }
        let (status, next) = call(
            &service,
            "POST",
            &path,
            &new_id(),
            Some(&token),
            Some(json!({"idempotency_key":new_id(),"amount":1})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{next}");
        balance += 1;
        assert_eq!(next["balance"], balance);
    }
    task.abort();
}

#[tokio::test]
async fn savings_and_investment_rollover_recovery_split_core() {
    let _clock = CLOCK_TEST.lock().await;
    let mut base = api().await;
    let state = base.state.clock.state().await.unwrap();
    if state.mode == bank::shared::clock::ClockMode::Live {
        assert_eq!(
            std::env::var("SALTATION_TEST_EXPECT_LIVE").as_deref(),
            Ok("1")
        );
        return;
    }
    if std::env::var("SAV_INV_RECOVERY_CHILD").is_err() {
        let (time, rolled, advanced): (DateTime<FixedOffset>, String, DateTime<FixedOffset>) = base
            .state
            .db
            .run(|s| s.query_row(&PENSION_CLOCK_SNAPSHOT, &[]))
            .await
            .unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .env("SAV_INV_RECOVERY_CHILD", "1")
            .env("SALTATION_CORE_PRODUCT_SIGNING_KEY", "tier2-recovery-key")
            .args([
                "--exact",
                "savings_and_investment_rollover_recovery_split_core",
                "--nocapture",
            ])
            .status();
        base.state
            .db
            .run(move |s| {
                s.execute(&RESTORE_PENSION_CLOCK, &[&time, &rolled, &advanced])?;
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
    let rpc = "tier2-recovery-rpc";
    let client =
        bank::core_rpc::CoreClient::new(format!("http://{}", listener.local_addr().unwrap()), rpc)
            .unwrap();
    base.state.core_rpc_token = Some(rpc.into());
    let core = bank::core_rpc::router().with_state(base.state.clone());
    let task = tokio::spawn(async move { axum::serve(listener, core).await.unwrap() });
    let service = recovery_service(&client).await;
    let mut pending = Vec::new();
    for (domain, op, posted) in [
        ("savings", "contribute", true),
        ("savings", "contribute", false),
        ("savings", "close", true),
        ("savings", "close", false),
        ("investment", "deposit", true),
        ("investment", "deposit", false),
        ("investment", "withdraw", true),
        ("investment", "withdraw", false),
    ] {
        let credit = matches!(op, "close" | "withdraw");
        let a = customer(&base, 2_000_000).await;
        let account = a.account.clone();
        let owner: i64 = base
            .state
            .db
            .run(move |s| s.query_row(&PENSION_OWNER, &[&account]))
            .await
            .unwrap();
        let savings = domain == "savings";
        let (root, field, open) = if savings {
            (
                "/savings/v1/plans",
                "plan_no",
                json!({"idempotency_key":new_id(),"linked_account_no":a.account,"monthly_amount":100_000,"term_months":3}),
            )
        } else {
            (
                "/investment/v1/accounts",
                "inv_account_no",
                json!({"idempotency_key":new_id(),"linked_account_no":a.account,"initial_deposit":100_000}),
            )
        };
        let (status, opened) = call(
            &service,
            "POST",
            root,
            &new_id(),
            Some(&a.token),
            Some(open),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{opened}");
        let no = opened[field].as_str().unwrap().to_owned();
        if op == "close" {
            let (status, plan) = call(
                &service,
                "GET",
                &format!("{root}/{no}"),
                &new_id(),
                Some(&a.token),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{plan}");
            assert_eq!(plan["total_paid_amount"], 100_000);
        }
        let key = new_id();
        let derived = hex(&Sha256::digest(
            json!([domain, op, owner, no, key]).to_string(),
        ));
        let mut body = json!({"idempotency_key":key});
        if !savings {
            body["amount"] = json!(100_000);
        }
        let (stmt, serialized) = if savings {
            (
                SqlStmt {
                    name: "test.reserve_savings",
                    sql: include_str!("../crates/service/src/features/savings/sql/reserve.sql"),
                },
                json!({(if credit { "Close" } else { "Contribute" }):body}),
            )
        } else {
            (
                SqlStmt {
                    name: "test.reserve_investment",
                    sql: include_str!("../crates/service/src/features/investment/sql/reserve.sql"),
                },
                json!({(if credit { "Withdraw" } else { "Deposit" }):body}),
            )
        };
        let reserve_key = derived.clone();
        let lock = no.clone();
        base.state
            .db
            .run(move |s| {
                s.execute(&stmt, &[&reserve_key, &lock, &serialized.to_string(), &end])?;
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
                amount: 100_000,
                kind: if credit {
                    MovementKind::Credit
                } else {
                    MovementKind::Debit
                },
                reason: if op == "close" {
                    MovementReason::SavingsPayout
                } else if op == "withdraw" {
                    MovementReason::InvestmentWithdrawal
                } else if savings {
                    MovementReason::SavingsContribution
                } else {
                    MovementReason::InvestmentDeposit
                },
                source_account_no: (!credit).then(|| a.account.clone()),
                target_account_no: credit.then(|| a.account.clone()),
                product_domain: domain.into(),
                product_ref: no.clone(),
                idempotency_key: derived.clone(),
                caller_kind: CallerKind::ProductService,
                caller_id: domain.into(),
                print_content: None,
            };
            let token = product_token("tier2-recovery-key", domain, domain);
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
            savings,
            posted,
            a.token,
            format!("{root}/{no}"),
            op,
            body,
            derived,
        ));
    }
    drop(service);
    assert!(base.state.clock.advance(1).await.unwrap().rolled_through >= business_date(end));
    let service = recovery_service(&client).await;
    for (savings, posted, token, path, op, body, derived) in pending {
        let (status, result) = call(
            &service,
            "POST",
            &format!("{path}/{op}"),
            &new_id(),
            Some(&token),
            Some(body),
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
        let effects = if savings {
            SqlStmt {
                name: "test.savings_effects",
                sql: "SELECT (SELECT COUNT(*) FROM transfer t JOIN transaction_request r ON r.request_id=t.request_id WHERE r.idem_key=o.operation_key) FROM savings_operation o WHERE operation_key=:1 AND result IS NOT NULL",
            }
        } else {
            SqlStmt {
                name: "test.investment_effects",
                sql: "SELECT (SELECT COUNT(*) FROM transfer t JOIN transaction_request r ON r.request_id=t.request_id WHERE r.idem_key=o.operation_key) FROM investment_operation o WHERE operation_key=:1 AND result IS NOT NULL",
            }
        };
        let count: i64 = base
            .state
            .db
            .run(move |s| s.query_row(&effects, &[&derived]))
            .await
            .unwrap();
        assert_eq!(count, i64::from(posted));
        if matches!(op, "close" | "withdraw") {
            let (status, detail) =
                call(&service, "GET", &path, &new_id(), Some(&token), None).await;
            assert_eq!(status, StatusCode::OK, "{detail}");
            if savings {
                assert_eq!(detail["status"], if posted { "CLOSED" } else { "ACTIVE" });
                if posted {
                    continue;
                }
            } else {
                assert_eq!(detail["cash_balance"], if posted { 0 } else { 100_000 });
            }
        }
        let (next, body) = if op == "withdraw" {
            (
                if posted { "deposit" } else { "withdraw" },
                json!({"idempotency_key":new_id(),"amount":1000}),
            )
        } else if savings {
            ("close", json!({"idempotency_key":new_id()}))
        } else if posted {
            (
                "trades",
                json!({"idempotency_key":new_id(),"side":"BUY","symbol_code":"KR001","symbol_name":"Example","quantity":1,"unit_price":1000}),
            )
        } else {
            ("deposit", json!({"idempotency_key":new_id(),"amount":1000}))
        };
        let (status, result) = call(
            &service,
            "POST",
            &format!("{path}/{next}"),
            &new_id(),
            Some(&token),
            Some(body),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{result}");
    }
    task.abort();
}

#[tokio::test]
async fn mydata_accounts_snapshot_is_consistent_under_concurrent_contributions() {
    let _clock = CLOCK_TEST.lock().await;
    let api = api().await;
    let total = 2_000_000_i64;
    let owner = customer(&api, total).await;
    let (status, plan) = call(&api.public, "POST", "/savings/v1/plans", &new_id(), Some(&owner.token),
        Some(json!({"idempotency_key":new_id(),"linked_account_no":owner.account,"monthly_amount":100_000,"term_months":12}))).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    let plan_no = plan["plan_no"].as_str().unwrap();
    let mut reader_state = api.state.clone();
    reader_state.db = Db::connect(&DbConfig {
        min_sessions: 1,
        max_sessions: 1,
        ..DbConfig::from_env().unwrap()
    })
    .unwrap();
    let router = bank::app::service_router(reader_state.clone());
    let contract: serde_json::Value =
        serde_yaml::from_str(include_str!("../../contracts/openapi/mydata.yaml")).unwrap();
    let schema = contract
        .pointer("/paths/~1mydata~1v1~1accounts/get/responses/200/content/application~1json/schema")
        .unwrap();
    let validator = jsonschema::draft202012::new(schema).unwrap();
    let read = || async {
        let (status, body) = call(
            &router,
            "GET",
            "/mydata/v1/accounts",
            &new_id(),
            Some(&owner.token),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        validator.validate(&body).unwrap();
        let demand = body["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["account_no"] == owner.account)
            .unwrap();
        let savings = body["savings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["plan_no"] == plan_no)
            .unwrap();
        let paid = savings["balance_amt"].as_i64().unwrap();
        assert_eq!(demand["balance_amt"].as_i64().unwrap() + paid, total);
        paid
    };
    const DEBIT: SqlStmt = SqlStmt {
        name: "test.snapshot_debit",
        sql: "UPDATE account SET balance=balance-100 WHERE account_no=:1",
    };
    const CONTRIBUTE: SqlStmt = SqlStmt {
        name: "test.snapshot_contribute",
        sql: "UPDATE savings_plan SET total_paid_amount=total_paid_amount+100 WHERE plan_no=:1",
    };
    const RESTORE_ACCOUNT: SqlStmt = SqlStmt {
        name: "test.snapshot_restore_account",
        sql: "UPDATE account SET balance=balance+3200 WHERE account_no=:1",
    };
    const RESTORE_PLAN: SqlStmt = SqlStmt {
        name: "test.snapshot_restore_plan",
        sql: "UPDATE savings_plan SET total_paid_amount=total_paid_amount-3200 WHERE plan_no=:1",
    };
    let initial = read().await;
    let writer = async {
        for _ in 0..32 {
            let account = owner.account.clone();
            let plan = plan_no.to_owned();
            api.state
                .db
                .run(move |s| {
                    assert_eq!(s.execute(&DEBIT, &[&account])?, 1);
                    assert_eq!(s.execute(&CONTRIBUTE, &[&plan])?, 1);
                    s.commit()
                })
                .await
                .unwrap();
            tokio::task::yield_now().await;
        }
    };
    let reader = async {
        for _ in 0..32 {
            read().await;
        }
    };
    tokio::join!(reader, writer);
    assert_eq!(read().await, initial + 3200);
    let restore_account = owner.account.clone();
    let restore_plan = plan_no.to_owned();
    api.state
        .db
        .run(move |s| {
            assert_eq!(s.execute(&RESTORE_ACCOUNT, &[&restore_account])?, 1);
            assert_eq!(s.execute(&RESTORE_PLAN, &[&restore_plan])?, 1);
            s.commit()
        })
        .await
        .unwrap();
    assert_eq!(read().await, initial);
    reader_state
        .db
        .run(move |s| {
            assert_eq!(s.execute(&DEBIT, &[&owner.account])?, 1);
            s.rollback()
        })
        .await
        .unwrap();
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
async fn pension_real_rpc_response_loss_recovers_after_service_restart() {
    let _clock = CLOCK_TEST.lock().await;
    if std::env::var("pension_real_rpc_response_loss_recovers_after_service_restart_CHILD").is_err()
    {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .env(
                "pension_real_rpc_response_loss_recovers_after_service_restart_CHILD",
                "1",
            )
            .env("SALTATION_CORE_PRODUCT_SIGNING_KEY", "response-loss-key")
            .args([
                "--exact",
                "pension_real_rpc_response_loss_recovers_after_service_restart",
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
        let service = recovery_service(&client).await;
        let body = json!({"idempotency_key":new_id(),"linked_account_no":a.account,"pension_type":"IRP","initial_contribution":40_000});
        let (status, failed) = network_call(
            &service,
            "POST",
            "/pension/v1/accounts",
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
        assert!(pending["pensions"].as_array().unwrap().is_empty());
        let demand = pending["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["account_no"] == a.account)
            .unwrap();
        assert_eq!(demand["balance_amt"], 260_000);
        let client = bank::core_rpc::CoreClient::new(core_url, "response-loss-rpc").unwrap();
        let service = recovery_service(&client).await;
        let filter = format!("%{}%", body["idempotency_key"].as_str().unwrap());
        let operation_key: String = base.state.db.run(move |s| s.query_row(&SqlStmt {
        name: "test.response_loss_pending_key",
        sql: "SELECT operation_key FROM pension_operation WHERE request_body LIKE :1 AND result IS NULL AND pension_lock IS NOT NULL",
    }, &[&filter])).await.unwrap();
        let reference = hex(&Sha256::digest(format!("pending:pension:{operation_key}")));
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
        assert_eq!(entry["domain"], "pension");
        assert!(entry["age_seconds"].as_i64().unwrap() >= 0);
        assert!(entry["decided_at"].is_string());
        assert_eq!(entry.as_object().unwrap().len(), 4);
        assert!(!entry.to_string().contains(&operation_key));
        assert!(!entry.to_string().contains(&a.account));
        let reconciliation = json!({"domain":"pension","reference":reference});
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
            assert_eq!(visible["pensions"].as_array().unwrap().len(), 1);
        }

        let (status, recovered) = network_call(
            &service,
            "POST",
            "/pension/v1/accounts",
            &new_id(),
            Some(&a.token),
            Some(body.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{recovered}");
        let (status, replay) = network_call(
            &service,
            "POST",
            "/pension/v1/accounts",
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
        assert_eq!(settled["pensions"].as_array().unwrap().len(), 1);
        assert_eq!(
            settled["pensions"][0]["pension_no"],
            recovered["pension_no"]
        );
        let demand = settled["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["account_no"] == a.account)
            .unwrap();
        assert_eq!(demand["balance_amt"], 260_000);
        assert_eq!(settled["pensions"][0]["balance_amt"], 40_000);
        assert_eq!(settled["pensions"][0]["total_contributed"], 40_000);
        assert_eq!(settled["pensions"][0]["total_received"], 0);
        let pension_no = recovered["pension_no"].as_str().unwrap().to_owned();
        let product: (String, i64, i64) = base.state.db.run(move |s| s.query_row(&SqlStmt {
            name: "test.response_loss_pension_state",
            sql: "SELECT status, balance, total_contributed FROM pension_account WHERE pension_no=:1",
        }, &[&pension_no])).await.unwrap();
        assert_eq!(product, ("ACTIVE".into(), 40_000, 40_000));
        let number = format!("%{}%", body["idempotency_key"].as_str().unwrap());
        let finished: i64 = base.state.db.run(move |s| s.query_row(&SqlStmt {
        name: "test.response_loss_finished",
        sql: "SELECT COUNT(*) FROM pension_operation WHERE request_body LIKE :1 AND result IS NOT NULL AND pension_lock IS NULL",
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
        sql: "SELECT (SELECT COUNT(*) FROM transaction_request r WHERE r.idem_key=o.operation_key), (SELECT COUNT(*) FROM transfer t JOIN transaction_request r ON r.request_id=t.request_id WHERE r.idem_key=o.operation_key), (SELECT COUNT(*) FROM pension_transaction p WHERE p.idem_key=o.operation_key) FROM pension_operation o WHERE o.operation_key=:1",
    }, &[&operation_key])).await.unwrap();
        assert_eq!(counts, (1, 1, 1));
        proxy_task.abort();
        core_task.abort();
    }
}

#[tokio::test]
async fn pension_lifecycle_zero_open_payout_and_permanent_close() {
    let _clock = CLOCK_TEST.lock().await;
    let api = api().await;
    for closing_type in ["WITHDRAWAL", "PAYOUT"] {
        let a = customer(&api, 300_000).await;
        let (status, opened) = call(
            &api.public,
            "POST",
            "/pension/v1/accounts",
            &new_id(),
            Some(&a.token),
            Some(json!({
                "idempotency_key":new_id(), "linked_account_no":a.account,
                "pension_type":"IRP", "initial_contribution":0
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{opened}");
        let path = format!(
            "/pension/v1/accounts/{}",
            opened["pension_no"].as_str().unwrap()
        );
        let (status, detail) =
            call(&api.public, "GET", &path, &new_id(), Some(&a.token), None).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["status"], "ACTIVE");
        assert_eq!(detail["balance"], 0);
        let (status, funded) = call(
            &api.public,
            "POST",
            &format!("{path}/contribute"),
            &new_id(),
            Some(&a.token),
            Some(json!({"idempotency_key":new_id(),"amount":100_000})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{funded}");
        for remaining in [75_000, 50_000] {
            let (status, payout) = call(
                &api.public,
                "POST",
                &format!("{path}/withdraw"),
                &new_id(),
                Some(&a.token),
                Some(json!({"idempotency_key":new_id(),"amount":25_000,"tx_type":"PAYOUT"})),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{payout}");
            assert_eq!(payout["balance"], remaining);
            let (status, detail) =
                call(&api.public, "GET", &path, &new_id(), Some(&a.token), None).await;
            assert_eq!(status, StatusCode::OK, "{detail}");
            assert_eq!(detail["status"], "PAYOUT");
        }
        let (status, rejected) = call(
            &api.public,
            "POST",
            &format!("{path}/contribute"),
            &new_id(),
            Some(&a.token),
            Some(json!({"idempotency_key":new_id(),"amount":1})),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{rejected}");
        let close = json!({"idempotency_key":new_id(),"amount":50_000,"tx_type":closing_type});
        let (status, closed) = call(
            &api.public,
            "POST",
            &format!("{path}/withdraw"),
            &new_id(),
            Some(&a.token),
            Some(close.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{closed}");
        assert_eq!(closed["balance"], 0);
        for (suffix, body) in [
            ("contribute", json!({"idempotency_key":new_id(),"amount":1})),
            (
                "withdraw",
                json!({"idempotency_key":new_id(),"amount":1,"tx_type":"WITHDRAWAL"}),
            ),
            (
                "withdraw",
                json!({"idempotency_key":new_id(),"amount":1,"tx_type":"PAYOUT"}),
            ),
        ] {
            let (status, rejected) = call(
                &api.public,
                "POST",
                &format!("{path}/{suffix}"),
                &new_id(),
                Some(&a.token),
                Some(body),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT, "{rejected}");
        }
        let (status, replay) = call(
            &api.public,
            "POST",
            &format!("{path}/withdraw"),
            &new_id(),
            Some(&a.token),
            Some(close),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{replay}");
        let mut expected = closed.clone();
        let mut actual = replay.clone();
        for body in [&mut expected, &mut actual] {
            if let Some(map) = body.as_object_mut() {
                map.remove("api_tran_id");
                map.remove("api_tran_dtm");
                map.remove("request_id");
            }
        }
        assert_eq!(actual, expected);
        let (status, detail) =
            call(&api.public, "GET", &path, &new_id(), Some(&a.token), None).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["status"], "CLOSED");
        assert_eq!(detail["balance"], 0);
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
