SELECT MIN(seq) FROM savings_schedule WHERE plan_id=:1 AND status IN ('SCHEDULED','MISSED')
