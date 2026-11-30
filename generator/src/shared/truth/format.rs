use mongodb::bson::{Document, doc};

use super::recovery::RecoveryError;

pub const RUST_JOURNAL_FORMAT: &str = "saltation-gen-rust/1";
const FORMAT_FIELD: &str = "journal_format";

pub fn run_journal_format(run: &Document) -> Option<&str> {
    run.get_document("provenance")
        .ok()?
        .get_str(FORMAT_FIELD)
        .ok()
}

pub(super) fn require_rust_format(run: &Document) -> Result<(), RecoveryError> {
    if run_journal_format(run) != Some(RUST_JOURNAL_FORMAT) {
        return Err(RecoveryError::conflict("incompatible run journal format"));
    }
    Ok(())
}

pub(super) fn provenance_filter() -> Document {
    doc! { "provenance.journal_format": RUST_JOURNAL_FORMAT }
}

pub(super) fn rust_provenance(mut provenance: Document) -> Document {
    provenance.insert(FORMAT_FIELD, RUST_JOURNAL_FORMAT);
    provenance
}

pub(super) fn rust_inputs(mut inputs: Document) -> Document {
    inputs.insert(FORMAT_FIELD, RUST_JOURNAL_FORMAT);
    inputs
}
