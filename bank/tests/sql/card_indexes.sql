SELECT   index_name
FROM     user_indexes
WHERE    index_name IN ('CARD_ACCOUNT_IX', 'CARD_AUTHORIZATION_CARD_IX', 'CARD_NO_UK')
ORDER BY index_name
