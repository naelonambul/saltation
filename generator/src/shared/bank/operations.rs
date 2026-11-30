use reqwest::Method;

pub(super) struct Operation {
    pub(super) method: Method,
    pub(super) path: &'static str,
    pub(super) statuses: &'static [u16],
}

impl Operation {
    pub(super) fn resolve(&self, name: &str, value: &str) -> String {
        self.path.replace(name, value)
    }
}

pub(super) const SEED_CUSTOMERS: Operation = Operation {
    method: Method::POST,
    path: "/internal/v1/seed/customers",
    statuses: &[200],
};
pub(super) const SEED_ACCOUNTS: Operation = Operation {
    method: Method::POST,
    path: "/internal/v1/seed/accounts",
    statuses: &[200],
};
pub(super) const SEED_CARDS: Operation = Operation {
    method: Method::POST,
    path: "/internal/v1/seed/cards",
    statuses: &[200],
};
pub(super) const SEED_ANALYSTS: Operation = Operation {
    method: Method::POST,
    path: "/internal/v1/seed/analysts",
    statuses: &[200],
};
pub(super) const OUTBOX_BACKLOG: Operation = Operation {
    method: Method::GET,
    path: "/internal/v1/outbox",
    statuses: &[200],
};
pub(super) const LOGIN: Operation = Operation {
    method: Method::POST,
    path: "/v2.0/ext/auth/login",
    statuses: &[200],
};
pub(super) const BALANCE: Operation = Operation {
    method: Method::GET,
    path: "/v2.0/account/balance/fin_num",
    statuses: &[200, 404],
};
pub(super) const TRANSFER: Operation = Operation {
    method: Method::POST,
    path: "/v2.0/transfer/withdraw/fin_num",
    statuses: &[200, 422],
};
pub(super) const SEED_COUNTERPARTIES: Operation = Operation {
    method: Method::POST,
    path: "/internal/v1/seed/counterparties",
    statuses: &[200],
};
pub(super) const SEED_COUNTERPARTY_CLIENTS: Operation = Operation {
    method: Method::POST,
    path: "/internal/v1/seed/counterparty_clients",
    statuses: &[200],
};
pub(super) const CLOCK: Operation = Operation {
    method: Method::GET,
    path: "/internal/v1/clock",
    statuses: &[200],
};
pub(super) const CLOCK_SET: Operation = Operation {
    method: Method::POST,
    path: "/internal/v1/clock/set",
    statuses: &[200],
};
pub(super) const CLOCK_ADVANCE: Operation = Operation {
    method: Method::POST,
    path: "/internal/v1/clock/advance",
    statuses: &[200],
};
pub(super) const GO_LIVE: Operation = Operation {
    method: Method::POST,
    path: "/internal/v1/mode/live",
    statuses: &[200],
};
pub(super) const SMS: Operation = Operation {
    method: Method::GET,
    path: "/internal/v1/sms/{phone}",
    statuses: &[200, 404],
};
pub(super) const CLIENT_TOKEN: Operation = Operation {
    method: Method::POST,
    path: "/oauth/2.0/token",
    statuses: &[200],
};
pub(super) const CARD_AUTHORIZE: Operation = Operation {
    method: Method::POST,
    path: "/card/v1/authorize",
    statuses: &[200, 422],
};
pub(super) const INBOUND_DEPOSIT: Operation = Operation {
    method: Method::POST,
    path: "/v2.0/transfer/deposit/fin_num",
    statuses: &[200, 422],
};
pub(super) const INQUIRY_RECEIVE: Operation = Operation {
    method: Method::POST,
    path: "/v2.0/inquiry/receive",
    statuses: &[200, 422],
};
pub(super) const REGISTER_PAYEE: Operation = Operation {
    method: Method::POST,
    path: "/v2.0/ext/payees",
    statuses: &[200, 409, 422],
};
pub(super) const DELETE_PAYEE: Operation = Operation {
    method: Method::DELETE,
    path: "/v2.0/ext/payees",
    statuses: &[200, 404],
};
pub(super) const PASSWORD_RESET_REQUEST: Operation = Operation {
    method: Method::POST,
    path: "/v2.0/ext/auth/password_reset/request",
    statuses: &[200],
};
pub(super) const PASSWORD_RESET_CONFIRM: Operation = Operation {
    method: Method::POST,
    path: "/v2.0/ext/auth/password_reset/confirm",
    statuses: &[200, 401],
};
pub(super) const PAYEES: Operation = Operation {
    method: Method::GET,
    path: "/v2.0/ext/payees",
    statuses: &[200],
};
pub(super) const PRODUCTS: Operation = Operation {
    method: Method::GET,
    path: "/v2.0/ext/products",
    statuses: &[200],
};
pub(super) const DEPOSIT: Operation = Operation {
    method: Method::GET,
    path: "/v2.0/ext/deposits/{id}",
    statuses: &[200],
};
pub(super) const DEPOSIT_IDENTITY: Operation = Operation {
    method: Method::GET,
    path: "/internal/v1/deposits/{deposit_id}/identity",
    statuses: &[200],
};
pub(super) const LOAN: Operation = Operation {
    method: Method::GET,
    path: "/v2.0/ext/loans/{id}",
    statuses: &[200],
};
pub(super) const OPEN_DEPOSIT: Operation = Operation {
    method: Method::POST,
    path: "/v2.0/ext/deposits",
    statuses: &[200, 404, 422],
};
pub(super) const TAKE_LOAN: Operation = Operation {
    method: Method::POST,
    path: "/v2.0/ext/loans",
    statuses: &[200, 404, 422],
};
pub(super) const CLOSE_DEPOSIT: Operation = Operation {
    method: Method::POST,
    path: "/v2.0/ext/deposits/{id}/close",
    statuses: &[200, 404, 422],
};
pub(super) const REPAY_LOAN: Operation = Operation {
    method: Method::POST,
    path: "/v2.0/ext/loans/{id}/repay",
    statuses: &[200, 404, 422],
};
pub(super) const SEED_ATM_TERMINALS: Operation = Operation {
    method: Method::POST,
    path: "/internal/v1/seed/atm_terminals",
    statuses: &[200],
};
pub(super) const ATM_START_SESSION: Operation = Operation {
    method: Method::POST,
    path: "/atm/v1/session",
    statuses: &[200, 400, 404, 422, 503],
};
pub(super) const ATM_END_SESSION: Operation = Operation {
    method: Method::POST,
    path: "/atm/v1/session/end",
    statuses: &[200, 400, 401, 503],
};
pub(super) const ATM_WITHDRAW: Operation = Operation {
    method: Method::POST,
    path: "/atm/v1/cash/withdraw",
    statuses: &[200, 400, 401, 409, 422, 503],
};
pub(super) const ATM_DEPOSIT: Operation = Operation {
    method: Method::POST,
    path: "/atm/v1/cash/deposit",
    statuses: &[200, 400, 401, 409, 422, 503],
};
pub(super) const ATM_BALANCE: Operation = Operation {
    method: Method::GET,
    path: "/atm/v1/balance",
    statuses: &[200, 400, 401, 422, 503],
};
