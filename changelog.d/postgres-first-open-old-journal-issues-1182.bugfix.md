The first PostgreSQL open of a store with many old sync journal rows or old beliefs is faster. Clio now locks and reads the erasure marks and key slots of a group of rows together, not row by row.
