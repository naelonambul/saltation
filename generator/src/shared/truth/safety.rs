use super::RecoveryError;
use mongodb::bson::{Bson, Document};
const SECRET_FIELDS: [&str; 16] = [
    "access_token",
    "atm_pin",
    "atm_session_token",
    "auth",
    "authorization",
    "card_token",
    "code",
    "password",
    "phone",
    "pin",
    "refresh_token",
    "reset_code",
    "secret",
    "session_token",
    "sms_code",
    "token",
];
pub fn check_safe(document: &Document) -> Result<(), RecoveryError> {
    fn check_value(value: &Bson) -> Result<(), RecoveryError> {
        match value {
            Bson::Document(document) => check_safe(document),
            Bson::Array(items) => items.iter().try_for_each(check_value),
            _ => Ok(()),
        }
    }
    for (key, value) in document {
        if SECRET_FIELDS.contains(&key.to_lowercase().replace('-', "_").as_str()) {
            return Err(RecoveryError::conflict(
                "credential fields cannot be stored in the recovery journal",
            ));
        }
        check_value(value)?;
    }
    Ok(())
}
