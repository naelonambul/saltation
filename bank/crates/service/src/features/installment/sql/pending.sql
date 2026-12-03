SELECT COUNT(*) FROM installment_repayment WHERE contract_id=:1 AND transfer_id IS NULL AND rejected=0
