# Changelog

## 0.1.3
- Added `Resource::validate(fn(&Map) -> Vec<(field, message)>)`: cross-field rules run on create and update against the record as it would be after the write.
- Added `FieldKind::Secret` (write-only settings field, e.g. SMTP password): stored encrypted with `laravel::crypt`, shown to clients as an empty string when set and absent when unset, read server-side with `SettingsStore::secret` / `SettingsStore::values`. Must be neither localized nor public.

## 0.1.2
- Added `RecordGuard<U>`: per-record veto after `ResourceAuthorizer` for update/delete/restore/purge and every bulk item (receives the current record and, on update, the incoming values; one vetoed item rejects the whole bulk with 403).

## 0.1.1
- Added `resource`: `AdminRegistry`, `Resource`/`Field`, `ResourceStore`, JSON `_api` (`mount_routes`), `ResourceAuthorizer`.
- Validation rules (`max`, `min`, `regex`, `unique`), optimistic revisions, audit table, idempotent create, bulk trash/restore/purge.
- Verified on PostgreSQL 16 and SQLite; works with `laravel-rust` 0.1 and 0.2 (requirement widened to `>=0.1, <0.3`).
