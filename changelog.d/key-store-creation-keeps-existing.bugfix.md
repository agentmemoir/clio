On a filesystem without hard links, two Clio processes that create the key store at the same time now both use the first store, and a new key file gets its name only when it is complete.
