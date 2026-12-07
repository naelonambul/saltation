SELECT   table_name
FROM     user_tables
WHERE    table_name IN ('CARD', 'CARD_AUTHORIZATION')
ORDER BY table_name
