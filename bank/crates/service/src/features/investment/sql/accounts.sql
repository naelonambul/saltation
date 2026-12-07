SELECT   JSON_OBJECT('inv_account_no' VALUE inv_account_no, 'linked_account_no' VALUE linked_account_no, 'institution_code' VALUE institution_code, 'status' VALUE status, 'cash_balance' VALUE cash_balance, 'opened_at' VALUE opened_at)
FROM     investment_account
WHERE    customer_id=:1
ORDER BY inv_account_id
