<div align="center">
  <p align="center">
    <img src="data/icons/hicolor/scalable/apps/me.yashgaurkar.PgWatch.svg" width="84" height="84" alt="PgWatch Logo" />
  </p>

  <h1>PgWatch</h1>
  <p><strong>Inspect PostgreSQL catalogs, analyze query plans, monitor sessions and locks, and run guarded SQL natively on GNOME.</strong></p>

  <p>
    <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-Edition%202021-orange?logo=rust" alt="Rust Edition 2021" /></a>
    <a href="https://www.postgresql.org/"><img src="https://img.shields.io/badge/PostgreSQL-tokio--postgres-336791?logo=postgresql&logoColor=white" alt="PostgreSQL" /></a>
    <a href="https://gtk.org/"><img src="https://img.shields.io/badge/GTK-4-4A86CF?logo=gtk" alt="GTK 4" /></a>
    <a href="https://gnome.pages.gitlab.gnome.org/libadwaita/"><img src="https://img.shields.io/badge/Libadwaita-1.6-1C71D8?logo=gnome" alt="Libadwaita 1.6" /></a>
    <a href="https://mesonbuild.com/"><img src="https://img.shields.io/badge/Build-Meson%20%2B%20Cargo-2EC27E" alt="Meson + Cargo" /></a>
    <a href="COPYING"><img src="https://img.shields.io/badge/License-GPL--3.0--or--later-blue.svg" alt="GPL-3.0-or-later" /></a>
  </p>
</div>

**PgWatch** (`me.yashgaurkar.PgWatch`) is a native Linux PostgreSQL client built with **Rust**, **GTK4**, **Libadwaita**, and **Meson**, backed by a headless `tokio-postgres`, `postgres-native-tls`, and `sqlparser` core.

---

## Features

- **Persistent Sessions, TLS & Connection Diagnostics**
  - Maintains a long-lived PostgreSQL session (`PgSession`) per window on a shared Tokio runtime—supporting multi-statement transactions (`BEGIN`/`COMMIT`), `SET` parameters, temp tables, and live query cancellation.
  - Configurable **SSL / TLS Mode** (`Prefer`, `Require`, `Disable`) via `postgres-native-tls`, **Test Connection** diagnostics, optional **Session Read-Only Mode** (`SET default_transaction_read_only = on`), and remembered passwords stored through the system keyring/secret portal.
  - Connection errors are classified by category and SQLSTATE where available; structured connection logs omit error details and secret values.
  - Lifecycle guard (`is_connected`) with clean fallback to the disconnected view and error details when connecting fails.
- **Schema & Catalog Browsing**
  - Discovers schemas (`pg_namespace`) and relations (`pg_class`)—including tables, partitioned tables, views, and materialized views—alongside relation sizes (`pg_total_relation_size`).
  - Prioritizes `public` and user schemas above `pg_catalog` (`SYSTEM` badge), highlights active items with accent indicators, includes debounced search, and provides one-click **Quick Query** buttons on every table and view.
- **Relation Inspector**
  - Displays column types, nullability, defaults, primary keys (`pg_attribute` / `pg_index`), and index definitions (`pg_get_indexdef`).
  - Renders a bounded `LIMIT 100` row preview sized dynamically to the current window dimensions.
- **SQL Editor, 50/50 Split & Bundled JetBrains Mono**
  - Resizable initial 50/50 vertical split between the SQL editor and output grid while keeping manual divider resizing unrestricted.
  - Bundles `JetBrainsMono-Regular.ttf` via GResources and registers it with Fontconfig (`FcConfigAppFontAddFile`) at startup.
  - Selection-aware **Run Query** (`Ctrl+Enter` executes highlighted SQL or the full buffer), a live **Cancel** button during execution, elapsed query duration in the status pill, and an overflow menu for **EXPLAIN (ANALYZE, BUFFERS)**, **Sample SQL**, and **Clear**.
- **Text-Mode Result Grid, Safety Guards & Export**
  - Executes queries in PostgreSQL simple-query text mode so all PostgreSQL types (`uuid`, `numeric`, `timestamptz`, `date`, `jsonb`, arrays) render accurately while keeping `NULL` distinct from `""`, up to a `10,000`-row UI cap (`truncated` flag).
  - Fail-closed SQL risk guard via `sqlparser` (`PostgreSqlDialect`, preserving `$$...$$` dollar-quoted blocks) that prompts with `AdwAlertDialog` before `DROP`, `TRUNCATE`, unfiltered `DELETE`/`UPDATE`, or unparseable statements.
  - Runs `EXPLAIN (ANALYZE, BUFFERS)` on a separate read-only connection so it cannot roll back the user's transaction. The isolated connection does not share temporary tables or session-local `SET` values.
  - Supports one-click **Copy TSV** and a consolidated **Export** menu for **CSV** and **TSV** via `gtk::FileDialog::save`.
- **Query History & Live Session Monitoring**
  - Records executed queries and `EXPLAIN` plans with local timestamps, elapsed duration, status badges, click-to-reload into the SQL editor, and automatic `PASSWORD '...'` redaction.
  - Monitors `pg_stat_activity` and `pg_blocking_pids(pid)` over a dedicated read-only connection, independently of SQL execution and user transactions. Lost monitor connections are reconnected by the next refresh without marking the query connection disconnected.
  - Supports manual refresh or a 3-second auto-refresh that runs only while Sessions & Locks is open; refresh ticks are skipped while a prior request is still in flight.

---

## Architecture

PgWatch keeps database sessions, TLS, catalog introspection, and SQL parsing in `pgwatch-core`, isolated from the GTK4 / Libadwaita UI thread:

```mermaid
flowchart TB
    subgraph UI["GTK4 + Libadwaita Frontend (src/)"]
        Main["main.rs\n(GResources + Fontconfig JetBrains Mono)"]
        App["PgwatchApplication\n(me.yashgaurkar.PgWatch)"]
        Win["PgwatchWindow\n(Sidebar Hierarchy, 50/50 SQL & Grid,\nCancel & Timing, Inspector, Sessions & History)"]
    end

    subgraph Core["pgwatch-core (crates/pg-core)"]
        Parser["SQL Splitter, Fail-Closed Risk Guard\n& Password Redactor (PostgreSqlDialect)"]
        Session["Persistent PgSession + Shared Tokio Runtime\n(TLS Prefer/Require/Disable, CancelToken)"]
        Query["Simple-Query Text Mode, Read-Only EXPLAIN\n& Catalog/Session Introspection"]
    end

    subgraph DB["PostgreSQL Server"]
        Pg["PostgreSQL Backend\n(pg_catalog, EXPLAIN ANALYZE, pg_stat_activity)"]
    end

    Main --> App --> Win
    Win <--> Parser
    Win <--> Session
    Session <--> Query
    Query <--> Pg
```

---

## Repository Layout

```text
PgWatch/
├── Cargo.toml                  # Workspace manifest (. + crates/pg-core)
├── meson.build                 # Top-level Meson build configuration
├── data/
│   └── icons/hicolor/scalable/apps/
│       └── me.yashgaurkar.PgWatch.svg
├── crates/
│   └── pg-core/                # Headless Rust library (tokio-postgres, postgres-native-tls, sqlparser)
│       ├── Cargo.toml
│       └── src/
│           └── lib.rs
└── src/                        # GTK4 + Libadwaita application
    ├── main.rs
    ├── application.rs
    ├── window.rs
    ├── window.ui
    ├── fonts/
    │   └── JetBrainsMono-Regular.ttf
    └── pgwatch.gresource.xml
```

---

## Building & Running

### Run Core Unit Tests

```fish
cargo test -p pgwatch-core
```

### Build & Run with Meson

```fish
meson setup _build
meson compile -C _build
_build/src/pgwatch
```

*(In **GNOME Builder**, select the **Host** build configuration and press **Ctrl+F5** to build and run.)*

---

## License

Licensed under the **GNU General Public License v3.0 or later** (`GPL-3.0-or-later`). See `COPYING` for details.
