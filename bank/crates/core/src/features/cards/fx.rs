#[derive(Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct CardFields {
    pub idempotency_key: String,
    pub card_no: String,
    pub amount: String,
    pub currency: String,
    pub merchant_name: String,
    pub mcc: String,
    pub country: String,
    pub entry_mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latitude: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub longitude: Option<String>,
}

#[derive(Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct Validated {
    pub message: CardFields,
    pub amount: u64,
    pub krw_amount: u64,
    /// Millionths of a degree, preserving exact decimal precision.
    pub latitude: Option<i64>,
    pub longitude: Option<i64>,
}
