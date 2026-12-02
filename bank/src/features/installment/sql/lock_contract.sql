SELECT contract_id,linked_account_no,remaining_principal FROM installment_contract WHERE customer_id=:1 AND contract_no=:2 AND disburse_transfer_id IS NOT NULL FOR UPDATE
