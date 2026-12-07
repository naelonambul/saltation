-- test.customer_id_by_phone
SELECT   customer_id
FROM     customer
WHERE    phone = :phone
