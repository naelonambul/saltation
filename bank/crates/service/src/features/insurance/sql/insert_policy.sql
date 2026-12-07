INSERT INTO insurance_policy (policy_no
                            , institution_code
                            , customer_id
                            , linked_account_id
                            , linked_account_no
                            , product_code
                            , status
                            , monthly_premium
                            , coverage_limit
                            , term_months
                            , idem_key
                            , opened_at
                            , maturity_date
                             )
VALUES      (:1
           , :2
           , :3
           , :4
           , :5
           , :6
           , 'ACTIVE'
           , :7
           , :8
           , :9
           , :10
           , :11
           , TO_DATE(:12, 'YYYY-MM-DD')
            )
