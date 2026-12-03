//! Banking features. Each feature exposes only its router; everything else in
//! a feature is private to it, so one feature cannot use another's internals.

pub use bank_service::features::accounts;
pub mod accounts_lifecycle;
pub use bank_service::features::admin;
pub mod auth {
    pub use bank_core::features::auth::AuthSessionExpiryJob;
    pub use bank_service::features::auth::*;
}
pub use bank_service::features::internal;
pub mod outbox_relay;
pub use bank_service::features::payees;
pub use bank_service::features::transfers;

pub use bank_service::features::inbound;

pub use bank_service::features::password_reset;

pub mod deposits {
    pub use bank_core::features::deposits::core::MaturityJob;
    pub use bank_service::features::deposits::*;
}

pub use bank_service::features::loans;

pub mod daily_close;

pub mod atm {
    pub use bank_core::features::atm::AtmSessionExpiryJob;
    pub use bank_service::features::atm::*;
}

pub use bank_service::features::cards;

pub mod installment {
    pub use bank_core::features::installment::InstallmentOverdueJob;
    pub use bank_service::features::installment::*;
}
pub use bank_service::features::insurance;
pub use bank_service::features::investment;
pub use bank_service::features::mydata;
pub use bank_service::features::pension;
pub mod savings {
    pub use bank_core::features::savings::SavingsMissedJob;
    pub use bank_service::features::savings::*;
}
