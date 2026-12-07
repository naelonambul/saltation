SELECT     policy_id
         , linked_account_no
         , status
         , coverage_limit
         , total_paid_claims
         , monthly_premium
         , term_months
FROM       insurance_policy
WHERE      1=1
AND        customer_id =:1
AND        policy_no   =:2
FOR UPDATE
