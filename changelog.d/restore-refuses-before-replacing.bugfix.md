`clio backup restore` now stops before it replaces the database when it cannot lock the directory of the key store. Before, it replaced the database and kept the old key store.
