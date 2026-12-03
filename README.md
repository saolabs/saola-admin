# saola-admin

Versioned settings for Saola applications using Laravel for Rust 0.1.4.

- `SettingsGroup` defines typed fields, defaults, locale fallback and public visibility.
- `SettingsRegistry` validates unique group keys.
- `SettingsStore` reads and patches the `saola_settings` table. A patch supplies its base revision. A concurrent save returns `SettingsError::Conflict`.
- `values(group, locale, true)` projects public fields only. Use `false` for server-side application code. Authorize requests in the consuming application before allowing administrative reads or writes.

Call `create_settings_table` from a forward migration for a fresh database. The store uses the PHP table and JSON document shape, including legacy empty arrays and revision-zero rows. An existing shared table needs a schema and data check before reuse.

The initial field types are text, boolean, bounded integer and select. This crate currently provides the storage and validation layer. The admin UI, HTTP routes, rich text, URL fields, encrypted secrets and PHP event compatibility are pending.

PostgreSQL is the default driver. For SQLite, enable `database-sqlite` and disable the default features.

Run `cargo test --locked --all-features`.
