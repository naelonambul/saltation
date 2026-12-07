SELECT   JSON_OBJECT('symbol_code' VALUE symbol_code, 'symbol_name' VALUE symbol_name, 'quantity' VALUE quantity, 'cost_basis' VALUE cost_basis, 'avg_unit_price' VALUE avg_unit_price, 'last_unit_price' VALUE last_unit_price)
FROM     investment_holding
WHERE    inv_account_id=(SELECT   inv_account_id
                         FROM     investment_account
                         WHERE    1=1
                         AND      customer_id    =:1
                         AND      inv_account_no =:2
                        )
ORDER BY symbol_code
