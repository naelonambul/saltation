SELECT   JSON_OBJECT('pension_no' VALUE pension_no, 'institution_code' VALUE institution_code, 'linked_account_no' VALUE linked_account_no, 'pension_type' VALUE pension_type, 'status' VALUE status, 'total_contributed' VALUE total_contributed, 'total_withdrawn' VALUE total_withdrawn, 'total_received' VALUE total_received, 'balance' VALUE balance, 'opened_at' VALUE opened_at)
FROM     pension_account
WHERE    1=1
AND      customer_id =:1
AND      pension_no  =:2
