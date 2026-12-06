use mongodb::bson::Document;

pub const RUST_JOURNAL_FORMAT: &str = "saltation-gen-rust/1";
const FORMAT_FIELD: &str = "journal_format";

pub fn run_journal_format(run: &Document) -> Option<&str> {
    run.get_document("provenance")
        .ok()?
        .get_str(FORMAT_FIELD)
        .ok()
}

pub(super) fn rust_provenance(mut provenance: Document) -> Document {
    provenance.insert(FORMAT_FIELD, RUST_JOURNAL_FORMAT);
    provenance
}

pub(super) fn rust_inputs(mut inputs: Document) -> Document {
    inputs.insert(FORMAT_FIELD, RUST_JOURNAL_FORMAT);
    inputs
}
