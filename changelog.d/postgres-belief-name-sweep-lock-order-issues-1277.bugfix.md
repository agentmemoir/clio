Opening a PostgreSQL store takes the locks of old belief subject names in the same order as other writes, so the cleanup at open and a concurrent write no longer wait for each other in a circle.
