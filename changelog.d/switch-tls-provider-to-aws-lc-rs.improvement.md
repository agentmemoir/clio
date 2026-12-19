Changed the TLS crypto provider from ring to aws-lc-rs, because rustls 0.23.48 deprecates the ring provider. A `host:port` listed in `sync.allow_remotes` also admits `https://host:port`.
