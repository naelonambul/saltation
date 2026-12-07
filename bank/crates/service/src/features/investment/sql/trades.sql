SELECT   JSON_OBJECT('trade_no' VALUE trade_no, 'side' VALUE side, 'symbol_code' VALUE symbol_code, 'symbol_name' VALUE symbol_name, 'quantity' VALUE quantity, 'unit_price' VALUE unit_price, 'gross_amount' VALUE gross_amount, 'cash_balance_after' VALUE cash_balance_after, 'traded_at' VALUE traded_at)
FROM     investment_trade
WHERE    1=1
AND      customer_id    =:1
AND      inv_account_id =(SELECT   inv_account_id
                          FROM     investment_account
                          WHERE    inv_account_no=:2
                         )
ORDER BY traded_at DESC
       , trade_id DESC
FETCH    FIRST 50 ROWS ONLY
