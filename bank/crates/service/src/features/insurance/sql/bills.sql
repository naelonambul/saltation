SELECT   JSON_OBJECT('billing_seq' VALUE billing_seq, 'due_date' VALUE TO_CHAR(due_date, 'YYYY-MM-DD'), 'amount' VALUE amount, 'status' VALUE status, 'paid_at' VALUE paid_at, 'transfer_id' VALUE transfer_id)
FROM     insurance_premium_bill
WHERE    policy_id=(SELECT   policy_id
                    FROM     insurance_policy
                    WHERE    1=1
                    AND      customer_id =:1
                    AND      policy_no   =:2
                   )
ORDER BY billing_seq
