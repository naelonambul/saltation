SELECT quantity, last_unit_price
FROM investment_holding
WHERE inv_account_id = :1 AND symbol_code != :2 AND quantity > 0
