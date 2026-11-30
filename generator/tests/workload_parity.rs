use chrono::{NaiveDate, TimeDelta};
use saltation_gen::shared::{
    planning::{
        Instant, RunConfig, Schedule, ScheduleConfig, build_day_waves_digest,
        build_schedule_identity, build_schedule_with_maintenance, checkpoint_digest, day_buckets,
        episodes_digest, estimate_normal_requests, in_maintenance_window, index_scenarios,
        normal_amount, normal_episodes, parse_maintenance_minutes, planned_counts, scenario_work,
        work_for_day,
    },
    random::PythonRandom,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct Reference {
    schedule: Vec<Vector>,
}

#[derive(Deserialize)]
struct Vector {
    config: ScheduleConfig,
    seed: i64,
    first: NaiveDate,
    days: usize,
    cutover: Instant,
    episodes_digest: String,
    count: usize,
    first_episodes: Vec<Value>,
}

fn vectors() -> Vec<Vector> {
    serde_json::from_str::<Reference>(include_str!("fixtures/python_reference.json"))
        .expect("Python reference fixture")
        .schedule
}

impl Vector {
    fn schedule(&self, minutes: u32) -> Schedule {
        let customers = (0..self.config.population)
            .map(|slot| format!("customer-{slot}"))
            .collect::<Vec<_>>();
        build_schedule_with_maintenance(
            &self.config,
            self.seed,
            self.first,
            self.days,
            Some(self.cutover),
            &customers,
            minutes,
        )
        .expect("reference schedule")
    }
}

#[test]
fn matches_ordered_python_schedules_and_checkpoint_identities() {
    let expected = [
        (
            "sha256:5c6ff1af1212953836df4afafc5e6f72db29e673ec342a9c0b6dd484f58d8e43",
            "sha256:f5492f588f0e83193abbb3941c544c85ad3f8bb3b3867120b400e2ba515262a3",
            [14934, 141],
        ),
        (
            "sha256:d186f64efff09155ef3c54e35cfcdf182348cecba7148bd5d7cc5aeb69ddc71f",
            "sha256:55c01b709334f89f143a8649b7ee88fcd2fbef6e8370a08c6efebc898d7f19f1",
            [68, 11],
        ),
    ];
    let vectors = vectors();
    assert_eq!(vectors.len(), expected.len());
    for (vector, (full, backfill, operations)) in vectors.iter().zip(expected) {
        let schedule = vector.schedule(30);
        assert_eq!(schedule.episodes.len(), vector.count);
        assert_eq!(episodes_digest(&schedule.episodes), vector.episodes_digest);
        assert_eq!(
            json!(schedule.episodes[..vector.first_episodes.len()]),
            json!(vector.first_episodes)
        );
        let identity = build_schedule_identity(&schedule, vector.cutover);
        assert_eq!(identity.workload_version, 3);
        assert_eq!(identity.schedule_digest, full);
        assert_eq!(identity.backfill_schedule_digest, backfill);
        assert_eq!(
            [
                identity.planned_counts["backfill"].operations,
                identity.planned_counts["live"].operations
            ],
            operations
        );
        let counts = planned_counts(&schedule, true);
        assert!(counts["annual"]["B"] >= counts["annual"]["C"]);
    }
}

#[test]
fn python_maintenance_normal_activity_and_waves() {
    let vector = vectors().pop().expect("short schedule");
    for (input, minutes, expected) in [
        (
            "0",
            0,
            "sha256:23aa12ec7f3881b550a0d269822bd0b6af2e0d223616b52298b513d132e343bc",
        ),
        (
            " 1 ",
            1,
            "sha256:ea6438f8fd6b5a083df138e95c25163dcab026490b160e09710e05d60d94a9e5",
        ),
        ("", 30, vector.episodes_digest.as_str()),
    ] {
        assert_eq!(parse_maintenance_minutes(input).unwrap(), minutes);
        assert_eq!(
            episodes_digest(&vector.schedule(minutes).episodes),
            expected
        );
    }
    assert!(parse_maintenance_minutes("61").is_err());
    assert!(in_maintenance_window(vector.cutover, 30));
    assert!(!in_maintenance_window(
        vector.cutover + TimeDelta::minutes(30),
        30
    ));

    let schedule = vector.schedule(30);
    let day = vector.first + TimeDelta::days(1);
    let normal = normal_episodes(&schedule, &vector.config, vector.seed, day, vector.first);
    assert_eq!(
        episodes_digest(&normal),
        "sha256:5bf8538b572ecdcaad5b4b2665ab89941e55510c38c64073d41ca4c82d87d9df"
    );
    let amounts: Vec<_> = normal
        .iter()
        .filter(|episode| episode.kind != "normal_login_balance")
        .map(|episode| normal_amount(&schedule, episode, vector.seed))
        .collect();
    assert_eq!(
        amounts,
        [
            94662, 450000, 21509, 100000, 13212, 12633, 40353, 45354, 84087, 5071, 80000, 27237,
            17544, 19162
        ]
    );
    assert_eq!(
        estimate_normal_requests(&schedule, &vector.config, 365, true),
        13_752
    );
    assert_eq!(
        estimate_normal_requests(&schedule, &vector.config, 3, false),
        78
    );

    let scenario = &schedule.episodes[..1];
    let due = scenario_work(vector.first, scenario);
    let waves: Vec<_> = due.into_iter().map(|item| vec![item]).collect();
    assert_eq!(
        build_day_waves_digest(&waves),
        "sha256:0a946195cecb88301cb5bd630817ea89971f8540783e854a211cd68ed89c2f75"
    );

    let run = RunConfig {
        live_at: Some(vector.cutover),
        ..RunConfig::new(vector.first)
    };
    let scenarios = index_scenarios(&schedule);
    let due = work_for_day(
        &schedule,
        &vector.config,
        &run,
        vector.seed,
        day,
        &scenarios[&day],
        false,
    );
    let atm = due
        .iter()
        .find(|item| {
            item.episode.id == "normal_atm:2024-01-02:customer-28" && item.step.op == "atm_withdraw"
        })
        .unwrap();
    assert_eq!(atm.step.args["terminal_id"], "ATM-28-001");
    assert_eq!(atm.step.context["device"], "dev-customer-28-laptop");
    let buckets = day_buckets(&due, 8, 60);
    let all_waves: Vec<_> = buckets
        .iter()
        .flatten()
        .map(|wave| wave.items.clone())
        .collect();
    assert_eq!(
        checkpoint_digest(&buckets),
        build_day_waves_digest(&all_waves)
    );
    assert_eq!(all_waves.into_iter().flatten().collect::<Vec<_>>(), due);
}

#[test]
fn python_mersenne_twister_integer_and_utf8_seed_streams() {
    let cases = [
        (
            PythonRandom::seeded_int(-36_893_488_147_419_103_261_i128),
            [148, 13, 87_807_755_281],
            0.5045781620217195,
            [10, 6, 2, 1, 15, 17],
            [53, 51, 75],
            [8, 7, 9, 4, 3, 10, 2, 5, 11, 6, 0, 1],
        ),
        (
            PythonRandom::seeded_str("비밀:7:atm_pin"),
            [74, 10, 963_032_391_309],
            0.8094848381276881,
            [11, 9, 2, 1, 8, 12],
            [38, 92, 40],
            [0, 4, 10, 9, 5, 3, 6, 7, 1, 8, 11, 2],
        ),
    ];
    for (mut rng, below, float, pool_sample, set_sample, shuffled) in cases {
        assert_eq!(
            [
                rng.randbelow(256),
                rng.randbelow(17),
                rng.randbelow(1 << 40)
            ],
            below
        );
        assert_eq!(rng.random(), float);
        assert_eq!(rng.sample_indices(19, 6), pool_sample);
        assert_eq!(rng.sample_indices(100, 3), set_sample);
        let mut items: Vec<_> = (0..12).collect();
        rng.shuffle(&mut items);
        assert_eq!(items, shuffled);
    }
}
