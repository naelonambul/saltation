SELECT quantity,cost_basis,avg_unit_price FROM investment_holding WHERE inv_account_id=:1 AND symbol_code=:2
