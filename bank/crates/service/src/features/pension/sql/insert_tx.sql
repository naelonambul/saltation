INSERT INTO pension_transaction (tx_type
                               , amount
                               , balance_after
                               , transfer_id
                               , idem_key
                               , occurred_at
                               , pension_id
                                )
SELECT   :1
       , :2
       , balance
       , :3
       , :4
       , :5
       , pension_id
FROM     pension_account
WHERE    pension_no=:6
