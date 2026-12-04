# Changelog

All notable changes are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/),
and the project follows [Semantic Versioning](https://semver.org/).

## [0.2.0] - 2026-12-03

### Changed

- **Breaking:** requires `laravel-rust` and `laravel-rust-database` 0.2 (they were 0.1.4). The package registers its migrations with the module-level `laravel::db::migrations!(fn ...)` of 0.2, and `TenancyConfig::tenant_migrations` is set from a function like that one.

### Added

- `cache_lock_on` and `restore_cache_lock_on`: cache locks that are separate per tenant.

## [0.1.1] - 2026-12-02

### Changed

- Requires `laravel-rust` 0.1.4 (was exactly 0.1.0) and `spatie-laravel-package-tools` 0.1.3.

## [0.1.0] - 2026-12-02

First public version.

### Added

- Tenancy as a scope: `Tenancy::run`, `run_for`, `central`, `resume`; tenants identified by domain,
  subdomain, path, header, request data or `Origin`.
- Database per tenant on SQLite, MySQL and PostgreSQL (schema mode on PostgreSQL), plus a row-level
  security mode with a lost-scope guard.
- Cache, tags, storage disks (local and S3), queues, mail, logs, broadcasting channels and
  configuration that follow the tenant.
- Resource syncing between central and tenant models, pending tenants, queued provisioning and
  deletion, maintenance mode, impersonation, storage links, `tenants:*` commands.
- Hardening: boot check for unpinned session/queue/cache connections, SQLite `ATTACH` guard,
  SSRF-safe tenant SMTP hosts.

### Not ported

See [PORT_BACKLOG.md](PORT_BACKLOG.md) for every item that is partial, pending on the framework,
or left out by design.
