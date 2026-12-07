SELECT   JSON_OBJECT('policy_no' VALUE policy_no, 'institution_code' VALUE institution_code, 'linked_account_no' VALUE linked_account_no, 'product_code' VALUE product_code, 'status' VALUE status, 'monthly_premium' VALUE monthly_premium, 'coverage_limit' VALUE coverage_limit, 'total_paid_claims' VALUE total_paid_claims, 'term_months' VALUE term_months, 'opened_at' VALUE opened_at, 'maturity_date' VALUE TO_CHAR(maturity_date, 'YYYY-MM-DD'))
FROM     insurance_policy
WHERE    1=1
AND      customer_id =:1
AND      policy_no   =:2
