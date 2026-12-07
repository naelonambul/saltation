SELECT   a.inv_account_no
       , a.linked_account_no
       , a.status
       , a.cash_balance
       , NVL((SELECT   SUM(h.quantity * h.last_unit_price)
              FROM     investment_holding h
              WHERE    h.inv_account_id = a.inv_account_id
             ), 0)
       , TO_CHAR(a.opened_at, 'YYYY-MM-DD"T"HH24:MI:SS.FF6TZH:TZM')
FROM     investment_account a
WHERE    a.customer_id = :1
ORDER BY a.inv_account_id
