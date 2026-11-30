mod clock;
mod manifest;
mod orchestration;
pub mod timing;
mod workload;

pub use crate::shared::planning::RunConfig;
pub use orchestration::run;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Backfill,
    Live,
    BackfillLive,
}
