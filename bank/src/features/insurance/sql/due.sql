SELECT MIN(billing_seq) FROM insurance_premium_bill WHERE policy_id=:1 AND status='DUE'
