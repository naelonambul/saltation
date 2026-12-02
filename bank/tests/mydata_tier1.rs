mod common;

use axum::http::StatusCode;
use bank::features::installment::InstallmentOverdueJob;
use bank::shared::clock::business_date;
use bank::shared::rollover::RolloverJob;
use common::{api, call, customer, new_id};
use serde_json::json;

#[tokio::test]
async fn mydata_installment_and_insurance_tier1_end_to_end() {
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

#[tokio::test]
async fn mydata_tier1_split_service_and_core_http_movements() {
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
    service_state.core_client =
        Some(bank::core_rpc::CoreClient::new(format!("http://{core_addr}"), rpc_token).unwrap());
    let service_router = bank::app::service_router(service_state);

    let (status, opened) = call(
        &service_router,
        "POST",
        "/installment/v1/contracts",
        &new_id(),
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

    let (status, enrolled) = call(
        &service_router,
        "POST",
        "/insurance/v1/policies",
        &new_id(),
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
    assert_eq!(demand["balance_amt"], 460_000);
    assert_eq!(demand["withdrawable_amt"], 460_000);
    core_task.abort();
}
