# Rigel Server — Project Instructions

Lightweight, self-hosted chat backend in Rust (`edition = 2024`, Axum, SQLx, **MySQL >= 8.0**, Tokio, WebSocket Gateway), designed to scale to several thousand users.

## Protocol & Product Scope

- **Source of truth**: **Fluxer** HTTP/Gateway spec first (`API_VERSION = 9` in `src/constants/mod.rs`); keep secondary compatibility with Discord/Spacebar where structs align naturally.
- **Out of Scope**: DMs / Group DMs, Voice / WebRTC, Stripe / billing, third-party OAuth2, quests, web admin panel, protobuf. Do not implement features for these even where protocol constants/fields exist as placeholders.
- **Still Planned / Partial**: Simple `.env` premium perk toggle, full local dynamic media uploads (currently `static/avatars/` + auto-synced Twemoji `static/emoji/` via `src/utils/assets.rs`), and full bot support (`Bot ` prefix stripping already exists in `src/utils/token.rs`).
- **Configuration**: Infrastructure bootstrap lives in `.env` (`src/config.rs`); mutable instance policy and branding live in MySQL `instance_settings` (`src/settings.rs` + `src/services/settings_service.rs`, hot-reloaded into `AppState`); fixed protocol limits live in `src/constants/limits.rs`.

## Architecture

Keep `1 file ≈ 1 clear responsibility`. Favor cohesive, deep modules over shallow micro-files; treat ~400–600 lines as a soft readability guide for new modules rather than a rigid cap.

- `src/routes/` — Axum handlers using extractors (`AuthUser`, `FluxerFeatures`, `AuditReason`, `AppJson`, `AppError`). **Zero SQL.**
- `src/services/` — Domain-grouped business logic & typed SQL (`sqlx::query_as` / `QueryBuilder`), including `admin/`, `startup_service/`, and `updater_service.rs`. **Zero raw `axum::http::StatusCode`** in new service errors — always use semantic `AppError::*` constructors from `src/error.rs`.
- `src/models/` — Typed DB (`*Row` with `SELECT_COLS` / `SELECT_FROM`), REST (`*Request` / `*Query` / `*Response`), and Gateway (`Partial*` / `*Event`) structs. Avoid raw `serde_json::Value` / `json!()` blobs where a struct fits.
- `src/db/` — Pool setup (`mod.rs`), baseline v0 schema (`schema.rs`), and versioned `schema_migrations` engine (`migrations/mod.rs`, `migrations/helpers.rs`, `migrations/registry.rs`, and per-version modules in `migrations/versions/vXXX_*.rs` with SHA-256 checksum verification).
- `src/gateway/` — WebSocket lifecycle, session flags/rate limiting, `GatewayHub`, and opcode handlers under `src/gateway/handlers/`.
- `src/cli.rs` & `src/tui/` — `clap` CLI (`admin`, `service`, `update`) and `ratatui` admin TUI (with live sync & internal metrics via `src/services/admin/live_sync.rs`, `src/metrics.rs`, `src/lib.rs`).
- `src/rate_limit.rs`, `src/constants/`, `src/utils/` — Bounded in-memory HTTP rate limiter, domain constants, and shared helpers.

## Database, Security & Scale Invariants

- **MySQL >= 8.0**: Target `utf8mb4` and evolve existing DBs automatically in `src/db/migrations/versions/vXXX_*.rs` (registered in `src/db/migrations/registry.rs`) via `INFORMATION_SCHEMA` helpers in `src/db/migrations/helpers.rs` (`ensure_column`, `ensure_index`, `ensure_foreign_key`, `drop_*_if_exists`) — **never** MariaDB-only syntax like `ADD COLUMN IF NOT EXISTS`. Add indexed `id_num` `VIRTUAL` columns for snowflake-paginated tables.
- **Zero N+1 & Bounded Memory**: Never execute SQL inside a `for` loop over members, channels, messages, or guilds; batch with `QueryBuilder` (`IN (...)`, chunked ~500–1,000 rows) + `HashMap` hydration. Always clamp `limit` parameters and enforce explicit upper bounds/eviction on in-memory caches and maps.
- **Transactions & Deadlocks**: Perform input validation, Argon2 hashing (`ARGON2_SEMAPHORE`), and read-only pre-checks outside `tx`; keep `tx` short and acquire `FOR UPDATE` locks in deterministic order (`guild` → `channel`/`role`/`member`, or sorted IDs).
- **AuthZ, IDOR & Input Hygiene**: Verify every target ID belongs to the target `guild_id`/`channel_id`, enforce `VIEW_CHANNEL` + `PermissionFlags` on HTTP routes and Gateway dispatches (`dispatch_channel_with_ctx`, `dispatch_guild`, `dispatch_user`), enforce role hierarchy (`actor_highest > target_highest`, never modifying the owner or `@everyone` position), validate snowflakes (`validate_snowflake`), reject control chars (`reject_control_chars`), escape `LIKE` wildcards (`escape_like`), and classify new routes in `src/rate_limit.rs`.
- **Gateway Sync**: Use `dispatch_to_sessions` / `dispatch_pre_serialized` for multi-session fan-out, keep `READY` in sync for stateful additions, and call `lazy_request::refresh_guild_member_lists` when roles, nicknames, members, or channel overwrites change.

## Coding Conventions & Workflow

- **Partial Updates**: Use `Option<Option<T>>` with `deserialize_double_option` on nullable `PATCH` fields (`None` = omitted vs `Some(None)` = `null`).
- **Capabilities**: Respect `FluxerFeatures` / `SessionFlags` only where the Fluxer spec gates features (e.g. `channel_threads`).
- **Safety**: **No `.unwrap()` or `.expect()`** outside `#[cfg(test)]` modules (except fatal startup setup in `main.rs`).
- **Language**: Logs, error messages, code comments, and commit messages in **English only**; keep comments minimalist (explain non-obvious invariants only).
- **Releases**: Bump `version` in `Cargo.toml`, run `cargo check` to update `Cargo.lock`, commit with `chore(release): bump vX.Y.Z[-pre]`, and push matching tag `vX.Y.Z[-pre]` to trigger `.github/workflows/release.yml` (tags containing `-` publish as pre-release).
- **Breaking Changes**: Clean breaking changes (DB schema, REST/Gateway payloads, `.env`, internal refactors) are welcome over backwards-compatibility hacks — always flag what breaks, why it is worthwhile, and any action required.
- **Tests & Verification**: Write unit tests (`#[cfg(test)]`) for pure logic and keep `tests/api_smoke/` working without a live MySQL server. Always finish code changes with `cargo fmt && cargo check && cargo clippy --all-targets -- -D warnings && cargo test`.