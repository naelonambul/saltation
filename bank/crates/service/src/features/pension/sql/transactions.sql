SELECT   JSON_OBJECT('tx_type' VALUE tx_type, 'amount' VALUE amount, 'balance_after' VALUE balance_after, 'transfer_id' VALUE transfer_id, 'occurred_at' VALUE occurred_at)
FROM     pension_transaction
WHERE    pension_id=(SELECT   pension_id
                     FROM     pension_account
                     WHERE    1=1
                     AND      customer_id =:1
                     AND      pension_no  =:2
                    )
ORDER BY tx_id DESC
FETCH    FIRST 50 ROWS ONLY
