INSERT INTO installment_contract(contract_no
                               , customer_id
                               , linked_account_id
                               , linked_account_no
                               , principal
                               , remaining_principal
                               , installment_count
                               , status
                               , idem_key
                               , opened_at
                               , disburse_transfer_id
                                )
VALUES      (:1
           , :2
           , :3
           , :4
           , :5
           , :6
           , :7
           , 'ACTIVE'
           , :8
           , :9
           , :10
            )
