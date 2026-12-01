# tenancy-rust

Port of [archtechx/tenancy](https://github.com/archtechx/tenancy) to [Laravel for Rust](https://github.com/laravel/rust),
built with [`spatie-laravel-package-tools`](https://crates.io/crates/spatie-laravel-package-tools).
Multi-database tenancy first.

```sh
cargo test --features sqlite   # the package needs a driver; the app picks it on its own `laravel` dependency

quay start tenancy-mysql       # MySQL 8.4 on 127.0.0.1:33081 (docker-compose.yml), managed by Quay
quay start tenancy-postgres    # PostgreSQL 17 on 127.0.0.1:33082
quay start tenancy-s3          # S3-compatible server on 127.0.0.1:33083 (buckets tenancy-a, tenancy-b)
TENANCY_TEST_DB=mysql    cargo test --features sqlite,mysql
TENANCY_TEST_DB=postgres cargo test --features sqlite,postgres
cargo test --features sqlite,s3     # includes the per-tenant S3 disk tests
```

All three backends run the same tests (139 with the `s3` feature). On MySQL and PostgreSQL each test gets its own central and tenant databases;
leftovers from earlier runs are dropped when a test binary starts.

## Port status

See [PORT_BACKLOG.md](PORT_BACKLOG.md): what is ported from the PHP package, what is not, and in what order.
