ALTER TABLE transaction_request MODIFY (idem_scope VARCHAR2(67), idem_key VARCHAR2(64))
/
DECLARE
BEGIN
  FOR c IN (SELECT constraint_name FROM user_constraints
            WHERE table_name = 'TRANSFER' AND constraint_type = 'C'
              AND UPPER(search_condition_vc) LIKE '%KIND%'
              AND REGEXP_LIKE(search_condition_vc, '(^|[^[:alnum:]_])IN[[:space:]]*\(', 'i')
              AND NOT REGEXP_LIKE(search_condition_vc, 'IS[[:space:]]+NOT[[:space:]]+NULL', 'i')) LOOP
    EXECUTE IMMEDIATE 'ALTER TABLE transfer DROP CONSTRAINT "' || c.constraint_name || '"';
  END LOOP;
  EXECUTE IMMEDIATE 'ALTER TABLE transfer ADD CONSTRAINT transfer_kind_ck CHECK
    (kind IN (''transfer'', ''inbound'', ''atm_cash'', ''term_open'', ''term_close'', ''loan_disburse'', ''loan_repay'', ''card_payment'', ''product_debit'', ''product_credit'', ''product_transfer''))';
END;
