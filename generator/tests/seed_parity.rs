use std::collections::{BTreeSet, HashSet};

use chrono::DateTime;
use mongodb::bson::doc;
use saltation_gen::shared::planning::digest;
use saltation_gen::shared::seed::{
    AnalystSeed, BATCH, CARD_FIXTURE_START, STAGE6_OPENING_BALANCE, WorldSeedOptions,
    fixture_mapping, make_card_fixture, make_clients, make_counterparties, make_customers,
    make_terminals, plan_world, valid_synthetic_card, validate_world_identity,
    world_customer_numbers,
};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct Reference {
    seed: Vec<SeedVector>,
}

#[derive(Deserialize)]
struct SeedVector {
    seed: i64,
    count: usize,
    start: i64,
    customers_digest: String,
}

#[test]
fn all_python_customer_vectors_match() {
    let reference: Reference =
        serde_json::from_str(include_str!("fixtures/python_reference.json")).unwrap();
    assert_eq!(reference.seed.len(), 3);
    for case in reference.seed {
        assert_eq!(
            digest(&json!(make_customers(case.seed, case.count, case.start))),
            case.customers_digest,
            "seed {}, start {}",
            case.seed,
            case.start,
        );
    }
}

#[test]
fn a_custom_signed_range_restarts_both_seed_streams() {
    let customers = make_customers(-7, 2, -1);
    assert_eq!(customers[0].customer_no, "C-0000001");
    assert_eq!(
        digest(&json!(customers[0].password)),
        "sha256:529ec4771946a16c0eb544e79caf4198f649a43e56517f24a6024effb982dea4"
    );
    assert_eq!(customers[0].atm_pin, "9320");
    assert_eq!(customers[1].customer_no, "C00000000");
    assert_eq!(customers[1].atm_pin, "8916");
}

#[test]
fn party_terminal_and_card_fixture_plans_match() {
    let counterparties = make_counterparties(7, 4);
    assert_eq!(counterparties[0].name, "강도윤");
    assert_eq!(counterparties[1].counterparty_type, "MERCHANT");
    assert_eq!(counterparties[2].institution_code, "903");
    assert_eq!(counterparties[3].account_no, "9010000000000003");
    let clients = make_clients(7);
    assert_eq!(clients[0].client_id, "cp-901");
    assert_eq!(
        digest(&json!(clients[0].client_secret)),
        "sha256:6d4f3712cf2feec5e035c27ca062f827245281625fdeb847669292bbcf824575"
    );
    assert_eq!(clients[2].scope, "oob");
    let terminals = make_terminals();
    assert_eq!(terminals.len(), 17);
    assert_eq!(terminals[0].longitude, "126.978000");
    assert_eq!(terminals[16].terminal_id, "ATM-50-001");
    assert_eq!(terminals[16].location, "세종");

    let fixture = make_card_fixture(7);
    assert_eq!(fixture[0].customer_no, format!("C{CARD_FIXTURE_START:08}"));
    assert_eq!(
        fixture
            .iter()
            .map(|row| row.opening_balance)
            .collect::<Vec<_>>(),
        [100_000, 1_000_000, 1_000_000, 1_000_000]
    );
}

#[test]
fn fixture_mapping_validates_reordered_accounts_and_cards() {
    let expected = HashSet::from(["a", "b"]);
    let rows = [
        json!({"account_no": "b", "card_no": "0000000000000216"}),
        json!({"account_no": "a", "card_no": "0000000000000208"}),
    ];
    let mapping = fixture_mapping(&rows, &expected, "card_no", valid_synthetic_card).unwrap();
    assert_eq!(mapping["a"], "0000000000000208");
    assert!(fixture_mapping(&rows[..1], &expected, "card_no", valid_synthetic_card).is_err());
    let duplicate = [
        rows[0].clone(),
        json!({"account_no": "a", "card_no": "0000000000000216"}),
    ];
    assert!(fixture_mapping(&duplicate, &expected, "card_no", valid_synthetic_card).is_err());
    assert!(!valid_synthetic_card("0000000000000217"));
    assert!(!valid_synthetic_card("1000000000000216"));
}

#[test]
fn stage6_plan_batches_by_slot_before_splitting_cohorts() {
    let start = 20;
    let numbers = world_customer_numbers(2 * BATCH + 5, start).unwrap();
    let dormant: BTreeSet<_> = numbers[..=BATCH]
        .iter()
        .chain(numbers.last())
        .cloned()
        .collect();
    let options = WorldSeedOptions {
        seed: 7,
        population: numbers.len(),
        start,
        dormant: &dormant,
        preparation_at: DateTime::parse_from_rfc3339("2024-01-01T00:00:00+09:00").unwrap(),
        first_at: DateTime::parse_from_rfc3339("2025-01-02T00:00:00+09:00").unwrap(),
        analysts: &[],
        run_id: Some("test-world"),
    };
    let plan = plan_world(&options).unwrap();
    assert_eq!(plan.numbers, numbers);
    let preparing = plan.customer_batches(true).collect::<Vec<_>>();
    let active = plan.customer_batches(false).collect::<Vec<_>>();
    assert_eq!(
        preparing.iter().map(Vec::len).collect::<Vec<_>>(),
        [BATCH, 1, 1]
    );
    assert_eq!(
        active.iter().map(Vec::len).collect::<Vec<_>>(),
        [BATCH - 1, 4]
    );
    let mut expected = make_customers(7 + start + BATCH as i64, BATCH, start + BATCH as i64);
    expected[1].opening_balance = STAGE6_OPENING_BALANCE;
    assert_eq!(active[0][0], expected[1]);
    assert!(
        preparing
            .iter()
            .flatten()
            .all(|row| row.opening_balance == 0)
    );
    assert!(
        active
            .iter()
            .flatten()
            .all(|row| row.opening_balance == STAGE6_OPENING_BALANCE)
    );

    let unknown = BTreeSet::from(["C99999999".to_owned()]);
    assert!(
        plan_world(&WorldSeedOptions {
            dormant: &unknown,
            ..options
        })
        .is_err()
    );
    let analyst = AnalystSeed {
        analyst_no: "one".into(),
        name: "A".into(),
        password: "synthetic".into(),
    };
    let duplicate = [analyst.clone(), analyst];
    assert!(
        plan_world(&WorldSeedOptions {
            analysts: &duplicate,
            ..options
        })
        .is_err()
    );
    assert!(
        plan_world(&WorldSeedOptions {
            first_at: options.preparation_at,
            preparation_at: options.first_at,
            ..options
        })
        .is_err()
    );
    assert!(world_customer_numbers(1, -1).is_err());
    assert!(world_customer_numbers(2, 99_999_999).is_err());
    assert_eq!(
        world_customer_numbers(1, 99_999_999).unwrap(),
        ["C99999999"]
    );
}

#[test]
fn stage6_roster_digest_matches_python_slot_order_and_rejects_changes() {
    let numbers = world_customer_numbers(2, 20).unwrap();
    let mut roster = [
        doc! {
            "customer_no": "C00000021",
            "account_no": "99800000021",
            "phone": "01000000021",
            "fintech_use_num": "000000000000099800000021",
            "card_no": "0000000000000216",
        },
        doc! {
            "customer_no": "C00000020",
            "account_no": "99800000020",
            "phone": "01000000020",
            "fintech_use_num": "000000000000099800000020",
            "card_no": "0000000000000208",
        },
    ];
    let expected = "891b49ba88b4ab10e2df89904e81e3c1fba3f49a5daa8ab6a7b4c67e4faae0c7";
    assert_eq!(
        validate_world_identity(&numbers, &roster, Some(expected)).unwrap(),
        expected
    );
    assert!(validate_world_identity(&numbers, &roster[..1], None).is_err());
    roster[0].insert("phone", "01000000121");
    assert!(validate_world_identity(&numbers, &roster, Some(expected)).is_err());
}
