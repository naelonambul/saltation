INSERT INTO savings_plan (plan_no
                        , customer_id
                        , linked_account_id
                        , linked_account_no
                        , monthly_amount
                        , total_paid_amount
                        , term_months
                        , idem_key
                        , opened_at
                        , maturity_date
                        , status
                         )
VALUES      (:1
           , :2
           , :3
           , :4
           , :5
           , :6
           , :7
           , :8
           , :9
           , :10
           , 'ACTIVE'
            )
