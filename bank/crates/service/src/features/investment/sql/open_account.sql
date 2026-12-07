INSERT INTO investment_account (inv_account_no
                              , customer_id
                              , linked_account_id
                              , linked_account_no
                              , cash_balance
                              , status
                              , idem_key
                              , opened_at
                               )
VALUES      (:1
           , :2
           , :3
           , :4
           , :5
           , 'ACTIVE'
           , :6
           , :7
            )
