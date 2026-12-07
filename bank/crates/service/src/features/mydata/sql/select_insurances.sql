SELECT   policy_no
       , linked_account_no
       , product_code
       , status
       , monthly_premium
       , coverage_limit
       , total_paid_claims
       , TO_CHAR(opened_at, 'YYYY-MM-DD"T"HH24:MI:SS.FF6TZH:TZM')
FROM     insurance_policy
WHERE    customer_id = :1
ORDER BY policy_id
