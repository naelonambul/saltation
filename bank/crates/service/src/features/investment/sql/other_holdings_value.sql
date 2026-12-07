SELECT   quantity
       , last_unit_price
FROM     investment_holding
WHERE    1=1
AND      inv_account_id = :1
AND      symbol_code    != :2
AND      quantity       > 0
