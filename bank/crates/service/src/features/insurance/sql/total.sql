UPDATE   insurance_policy
SET      total_paid_claims =total_paid_claims+:1
WHERE    policy_id         =:2
