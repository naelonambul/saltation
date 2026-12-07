INSERT INTO insurance_premium_bill (policy_id
                                  , billing_seq
                                  , due_date
                                  , amount
                                  , status
                                  , idem_key
                                  , transfer_id
                                  , paid_at
                                   )
SELECT   policy_id
       , :1
       , TO_DATE(:2, 'YYYY-MM-DD')
       , monthly_premium
       , :3
       , :4
       , :5
       , :6
FROM     insurance_policy
WHERE    policy_no=:7
