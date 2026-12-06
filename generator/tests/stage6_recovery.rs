use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, TimeDelta};
use saltation_gen::features::stage6::RunConfig;
use saltation_gen::features::stage6::lifecycle::timing::{
    LiveAdmission, checked_live_time, live_admission, partition_waves, pause_for_backlog,
};
use saltation_gen::shared::planning::{
    Due, Episode, Instant, ScheduleConfig, Step, Wave, day_buckets, plan_stage6, validate_timing,
};
use serde_json::json;

fn at(raw: &str) -> Instant {
    DateTime::parse_from_rfc3339(raw).unwrap()
}

fn due(id: &str, kind: &str, operation: &str, actor: &str, peer: Option<&str>, at: Instant) -> Due {
    Due {
        at,
        episode: Episode {
            id: id.into(),
            kind: kind.into(),
            start: at,
            roles: BTreeMap::from([("actor".into(), actor.into())]),
            window: "live".into(),
            carry_in: false,
        },
        step: Step {
            name: operation.into(),
            op: operation.into(),
            actor: actor.into(),
            offset: 0,
            args: Default::default(),
            peer: peer.map(str::to_owned),
            label: None,
            peer_label: None,
            context: BTreeMap::new(),
        },
        final_step: true,
    }
}

#[test]
fn admission_waits_for_committed_start_and_checks_expiration() {
    let planned = at("2026-01-04T10:00:00+09:00");
    let started = planned + TimeDelta::seconds(1);
    let end = started + TimeDelta::seconds(150);
    let mut observed =
        json!({"mode": "LIVE", "live_started_at": started, "business_time": planned});
    let scenario = Wave {
        index: 1,
        at: planned,
        items: vec![due("D", "D", "atm_deposit", "a", None, planned)],
    };
    assert_eq!(
        live_admission(&observed, started, end, &scenario).unwrap(),
        LiveAdmission::Wait(started)
    );
    observed["business_time"] = json!(started);
    assert_eq!(
        live_admission(&observed, started, end, &scenario).unwrap(),
        LiveAdmission::Execute(started)
    );
    observed["business_time"] = json!(end);
    assert!(live_admission(&observed, started, end, &scenario).is_err());
    let normal = Wave {
        index: 1,
        at: planned,
        items: vec![due("n", "normal_atm", "atm_deposit", "a", None, planned)],
    };
    assert_eq!(
        live_admission(&observed, started, end, &normal).unwrap(),
        LiveAdmission::Skip
    );
    observed["business_time"] = json!(started + TimeDelta::days(1));
    assert!(live_admission(&observed, started, end + TimeDelta::days(1), &scenario).is_err());
}

#[test]
fn admission_rejects_incomplete_naive_or_drifted_clock_states() {
    let planned = at("2026-01-04T10:00:00+09:00");
    for invalid in [
        json!(null),
        json!("invalid"),
        json!("2026-01-04T10:00:00"),
        json!("2026-01-04T10:00:02+09:00"),
        json!("2026-01-03T10:00:00+09:00"),
    ] {
        let live = json!({"mode": "LIVE", "live_started_at": invalid, "business_time": planned});
        assert!(checked_live_time(&live, planned).is_err());
    }
}

#[test]
fn waves_serialize_shared_peers_and_terminals() {
    let at = at("2026-01-04T10:00:00+09:00");
    let mut regional = due("4", "normal_atm", "atm_start", "e", None, at);
    regional
        .step
        .args
        .insert("terminal_id".into(), json!("ATM-26-001"));
    let items = [
        due("0", "normal_transfer", "transfer", "a", Some("b"), at),
        due("1", "normal_transfer", "transfer", "b", Some("c"), at),
        due("2", "normal_atm", "atm_start", "c", None, at),
        due("3", "normal_atm", "atm_deposit", "d", None, at),
        regional,
    ];
    let buckets = day_buckets(&items, 8, 60);
    let actors: Vec<Vec<_>> = buckets[0]
        .iter()
        .map(|wave| {
            wave.items
                .iter()
                .map(|item| item.step.actor.as_str())
                .collect()
        })
        .collect();
    assert_eq!(
        actors,
        vec![vec!["a"], vec!["b"], vec!["c"], vec!["d", "e"]]
    );
    assert_eq!(day_buckets(&items, 1, 60)[0].len(), 5);
}

#[test]
fn normal_chunks_are_bounded_and_split_at_scenario_waves() {
    let at = at("2026-01-04T10:00:00+09:00");
    let mut items: Vec<_> = (0..260)
        .map(|index| due(&index.to_string(), "normal_card", "card", "a", None, at))
        .collect();
    items.insert(259, due("s", "D", "atm_deposit", "b", None, at));
    let mut buckets = day_buckets(&items, 1, 60);
    let segments = partition_waves(buckets.remove(0), true);
    assert_eq!(
        segments
            .iter()
            .map(|segment| (segment.batch, segment.waves.len()))
            .collect::<Vec<_>>(),
        [(true, 256), (true, 3), (false, 1), (true, 1)],
    );
}

#[test]
fn live_only_steps_must_fit_the_measurement_window() {
    let first = NaiveDate::from_ymd_opt(2026, 1, 4).unwrap();
    let mut run = RunConfig {
        first,
        days: 4,
        live_at: Some(at("2026-01-07T10:00:00+09:00")),
        ..RunConfig::new(first)
    };
    let config = ScheduleConfig {
        population: 4,
        annual: Some(BTreeMap::new()),
        live: Some(BTreeMap::from([("D".into(), 1)])),
        normal: false,
        ..ScheduleConfig::default()
    };
    let (_, schedule, _) = plan_stage6(&config, &run, 7_i128).unwrap();
    run.live_seconds = 1;
    assert!(validate_timing(&schedule, &run).is_err());
}

#[test]
fn backlog_hysteresis_preserves_pause_until_below_resume_threshold() {
    assert!(!pause_for_backlog(false, 50_000));
    assert!(pause_for_backlog(false, 50_001));
    assert!(pause_for_backlog(true, 50_000));
    assert!(pause_for_backlog(true, 10_000));
    assert!(!pause_for_backlog(true, 9_999));
}

#[test]
fn late_bc_wave_waits_for_the_observed_kst_maintenance_window() {
    use saltation_gen::features::stage6::lifecycle::timing::live_admission_with_maintenance;

    let started = at("2026-01-04T23:50:00+09:00");
    let scheduled = at("2026-01-04T23:59:59+09:00");
    let now = at("2026-01-05T00:00:01+09:00");
    let reopen = at("2026-01-05T00:30:00+09:00");
    let measured_end = at("2026-01-05T01:00:00+09:00");
    let wave = Wave {
        index: 1,
        at: scheduled,
        items: vec![due("bc", "BC", "atm_withdraw", "a", None, scheduled)],
    };
    let observed = json!({"mode": "LIVE", "live_started_at": started, "business_time": now});
    assert_eq!(
        live_admission_with_maintenance(&observed, started, measured_end, &wave, 30).unwrap(),
        LiveAdmission::Wait(reopen)
    );
    assert_eq!(
        live_admission_with_maintenance(&observed, started, measured_end, &wave, 0).unwrap(),
        LiveAdmission::Execute(now)
    );
}
