`clio backup create` copies the SQLite key store in one read transaction, and restore refuses a key store that fails the SQLite integrity check before it places it.
