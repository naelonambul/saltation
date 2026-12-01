# MyData and Open Banking reference CSVs

## Summary

Add the three CSV references prepared from the previously delivered workbooks. Use a single header row, comma delimiters, and UTF-8 with BOM for Korean text in Excel. Keep each source URL and scope note with its records.

## Files and components that change

- `docs/mydata-dictionary-untyped.csv` contains 196 logical fields, 15 physical-column entries, and 43 physical tables. Its `record_kind` column identifies the original tab. Unconfirmed physical types are empty.
- `docs/mydata-dictionary-typed.csv` contains the seven Oracle physical type entries explicitly provided by the source. The MyData source version is unconfirmed.
- `docs/open-banking-api-v1-and-v3.3.6.csv` contains 18 historical Open Banking v1 endpoints and 47 KFTC v3.3.6 center-authentication endpoints. Reference version, URL version, and matching v1 method and path have separate columns.

## Order of work

1. Copy the three validated CSV artifacts into `docs/` after plan approval. Use `cmp` to confirm that each destination matches its prepared source.
2. Read back each file with Python's CSV parser using `utf-8-sig`. Verify the UTF-8 BOM, one header row, rectangular records, counts listed above, source references, and validity of the API match references. Review cells and metadata for credentials or customer records before publication.
3. Run `python3 scripts/repo.py status --change mydata-reference-docs` and `python3 scripts/repo.py verify --change mydata-reference-docs --full`. Record final verification evidence in the change review.

## Expected byproducts and cleanup

Retain the existing workbooks, prepared CSVs, and their conversion script in the originating session's artifact directory. Keep repository verification evidence under `.evidence/` and leave it out of version control. Keep the isolated worktree through approval and review.

## Rollback or recovery

Revert the documentation change if the references need to be removed or replaced. The separately prepared artifacts remain available.
