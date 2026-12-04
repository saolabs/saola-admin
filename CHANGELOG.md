# Changelog

## 0.1.1
- Added `resource`: `AdminRegistry`, `Resource`/`Field`, `ResourceStore`, JSON `_api` (`mount_routes`), `ResourceAuthorizer`.
- Validation rules (`max`, `min`, `regex`, `unique`), optimistic revisions, audit table, idempotent create, bulk trash/restore/purge.
- Verified on PostgreSQL 16 and SQLite; works with `laravel-rust` 0.1 and 0.2 (requirement widened to `>=0.1, <0.3`).
