use super::{bank::Context, random::PythonRandom};

const REGIONS: [&str; 8] = [
    "KR-11", "KR-26", "KR-27", "KR-28", "KR-29", "KR-30", "KR-31", "KR-41",
];

pub fn home_context(customer_no: &str) -> Context {
    let mut rng = PythonRandom::seeded_str(customer_no);
    let ip = format!(
        "10.{}.{}.{}",
        rng.randbelow(256),
        rng.randbelow(256),
        1 + rng.randbelow(254)
    );
    Context::new(
        ip,
        REGIONS[rng.randbelow(REGIONS.len())],
        format!("dev-{customer_no}"),
    )
}
