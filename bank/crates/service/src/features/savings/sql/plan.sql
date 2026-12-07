SELECT   JSON_OBJECT('plan_no' VALUE plan_no, 'institution_code' VALUE institution_code, 'linked_account_no' VALUE linked_account_no, 'monthly_amount' VALUE monthly_amount, 'total_paid_amount' VALUE total_paid_amount, 'term_months' VALUE term_months, 'status' VALUE status, 'opened_at' VALUE opened_at, 'closed_at' VALUE closed_at, 'maturity_date' VALUE TO_CHAR(maturity_date, 'YYYY-MM-DD'))
FROM     savings_plan
WHERE    1=1
AND      customer_id =:1
AND      plan_no     =:2
