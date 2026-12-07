INSERT INTO installment_open_request(customer_id
                                   , idem_key
                                   , linked_account_no
                                   , principal
                                   , installment_count
                                   , decided_at
                                    )
VALUES      (:1
           , :2
           , :3
           , :4
           , :5
           , :6
            )
