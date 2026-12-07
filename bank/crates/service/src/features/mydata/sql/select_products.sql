SELECT   p.product_id
       , p.product_type
       , p.name
       , pt.terms_id
       , pt.version
       , pt.term_months
       , pt.min_amount
       , pt.max_amount
       , pt.early_close_ok
FROM     product p JOIN product_terms pt
ON       pt.product_id = p.product_id
WHERE    pt.version    = (SELECT   MAX(v.version)
                          FROM     product_terms v
                          WHERE    v.product_id = p.product_id
                         )
ORDER BY p.product_id
