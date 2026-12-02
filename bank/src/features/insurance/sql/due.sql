SELECT MIN(billing_seq) FROM insurance_premium_bill WHERE policy_id=:1 AND status='DUE' AND (:2 IS NULL OR billing_seq=:2)
