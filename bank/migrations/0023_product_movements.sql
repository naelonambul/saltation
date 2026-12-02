DECLARE
  scope_width NUMBER;
  key_width NUMBER;
  current_count NUMBER;
  next_count NUMBER;
  expanded_count NUMBER;
BEGIN
  SELECT MAX(CASE WHEN column_name = 'IDEM_SCOPE' THEN char_length END),
         MAX(CASE WHEN column_name = 'IDEM_KEY' THEN char_length END)
    INTO scope_width, key_width FROM user_tab_columns WHERE table_name = 'TRANSACTION_REQUEST';
  IF scope_width < 67 THEN
    EXECUTE IMMEDIATE 'ALTER TABLE transaction_request MODIFY (idem_scope VARCHAR2(67))';
  END IF;
  IF key_width < 64 THEN
    EXECUTE IMMEDIATE 'ALTER TABLE transaction_request MODIFY (idem_key VARCHAR2(64))';
  END IF;
  SELECT COUNT(CASE WHEN constraint_name = 'TRANSFER_KIND_CK' THEN 1 END),
         COUNT(CASE WHEN constraint_name = 'TRANSFER_KIND_NEXT_CK' THEN 1 END),
         COUNT(CASE WHEN constraint_name = 'TRANSFER_KIND_CK' AND INSTR(search_condition_vc, '''product_transfer''') > 0 THEN 1 END)
    INTO current_count, next_count, expanded_count FROM user_constraints WHERE table_name = 'TRANSFER';
  IF next_count = 0 AND expanded_count = 0 THEN
    EXECUTE IMMEDIATE 'ALTER TABLE transfer ADD CONSTRAINT transfer_kind_next_ck CHECK
    (kind IN (''transfer'', ''inbound'', ''atm_cash'', ''term_open'', ''term_close'', ''loan_disburse'', ''loan_repay'', ''card_payment'', ''product_debit'', ''product_credit'', ''product_transfer''))';
    next_count := 1;
  END IF;
  IF current_count = 1 AND next_count = 1 THEN
    EXECUTE IMMEDIATE 'ALTER TABLE transfer DROP CONSTRAINT transfer_kind_ck';
    current_count := 0;
  END IF;
  IF next_count = 1 AND current_count = 0 THEN
    EXECUTE IMMEDIATE 'ALTER TABLE transfer RENAME CONSTRAINT transfer_kind_next_ck TO transfer_kind_ck';
  END IF;
END;
