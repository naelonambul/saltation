pub mod accounts;
pub mod accounts_lifecycle;
pub mod atm;
pub mod auth;
pub mod cards;
pub mod daily_close;
pub mod deposits;
pub mod inbound;
pub mod installment;
pub mod internal;
pub mod loans;
pub mod outbox_relay;
pub mod payees;
pub mod savings;
pub mod transfers;

pub fn register_jobs(registry: &mut crate::shared::rollover::Registry) {
    registry.register(std::sync::Arc::new(auth::AuthSessionExpiryJob));
    registry.register(std::sync::Arc::new(atm::AtmSessionExpiryJob));
    registry.register(std::sync::Arc::new(deposits::core::MaturityJob));
    registry.register(std::sync::Arc::new(installment::InstallmentOverdueJob));
    registry.register(std::sync::Arc::new(savings::SavingsMissedJob));
    for job in accounts_lifecycle::jobs() {
        registry.register(job);
    }
    registry.register(std::sync::Arc::new(daily_close::DailyCloseJob));
}
