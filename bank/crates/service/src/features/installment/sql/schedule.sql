INSERT INTO installment_schedule(contract_id
                               , installment_no
                               , due_date
                               , scheduled_amt
                               , status
                                )
VALUES      (:1
           , :2
           , :3
           , :4
           , 'SCHEDULED'
            )
