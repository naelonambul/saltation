SELECT amount,transfer_id,rejected,occurred_at FROM installment_repayment WHERE contract_id=:1 AND idem_key=:2
