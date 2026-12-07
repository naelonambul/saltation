SELECT   a.account_no
       , a.subtype
       , a.status
       , p.name
       , a.balance
FROM     account a JOIN product_terms pt
ON       pt.terms_id   = a.terms_id
JOIN     product p
ON       p.product_id  = pt.product_id
WHERE    a.customer_id = :1
ORDER BY a.account_id
