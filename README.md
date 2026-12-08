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

**PgWatch** (`me.yashgaurkar.PgWatch`) is a native Linux PostgreSQL client built with **Rust**, **GTK4**, **Libadwaita**, and **Meson**, backed by a headless `tokio-postgres` and `sqlparser` core.

---

## Features

* **Connection Diagnostics & Graceful Error Handling**
  * **Test Connection** check inside the connection dialog with live status reporting before opening a session.
  * Lifecycle guard (`is_connected`) and clean fallback to the disconnected view with error details when connecting or refreshing fails.
  * Optional **Session Read-Only Mode** (`SET default_transaction_read_only = on`).
* **Schema & Catalog Browsing**
  * Discovers schemas (`pg_namespace`) and relations (`pg_class`)—including tables, partitioned tables, views, and materialized views—alongside relation sizes (`pg_total_relation_size`).
  * Debounced sidebar search and bounded row rendering for responsive catalog navigation.
* **Relation Inspector**
  * Displays column types, nullability, defaults, primary keys (`pg_attribute` / `pg_index`), and index definitions (`pg_get_indexdef`).
  * Renders a scrollable row preview sized dynamically to the current window dimensions.
* **SQL Editor, 50/50 Split & Bundled JetBrains Mono**
  * Resizable initial 50/50 vertical split between the SQL editor and output grid while keeping manual divider resizing unrestricted.
  * Bundles `JetBrainsMono-Regular.ttf` via GResources and registers it with Fontconfig (`FcConfigAppFontAddFile`) at startup.
  * Keeps **Run Query** (`Ctrl+Enter`) prominent in the action bar while nesting **EXPLAIN (ANALYZE, BUFFERS)**, **Sample SQL**, and **Clear** inside a native overflow menu.
* **Result Grid, Guards & Export**
  * Streams text-mode results in `500`-row batches up to a `10,000`-row cap (`truncated` flag) while distinguishing `NULL` from empty strings (`""`), styling booleans, and aligning numeric values.
  * Splits multi-statement SQL via `sqlparser` (`PostgreSqlDialect`) while preserving `$$...$$` dollar-quoted blocks, and prompts with `AdwAlertDialog` before destructive `DROP`, `TRUNCATE`, or unfiltered `DELETE`/`UPDATE` statements.
  * Supports one-click **Copy TSV**, **Export CSV**, and **Export TSV** via `gtk::FileDialog::save`.
* **Query History & Live Session Monitoring**
  * Records executed queries and `EXPLAIN` plans with local date and time stamps, status badges, click-to-reload into the SQL editor, and history clearing.
  * Monitors `pg_stat_activity` and `pg_blocking_pids(pid)` on demand or via a 3-second auto-refresh toggle with proper timer cleanup.

---

## Architecture

PgWatch keeps database execution, catalog introspection, and SQL parsing in `pgwatch-core`, isolated from the GTK4 / Libadwaita UI thread:

```mermaid
flowchart TB
    subgraph UI["GTK4 + Libadwaita Frontend (src/)"]
        Main["main.rs\n(GResources + Fontconfig JetBrains Mono)"]
        App["PgwatchApplication\n(me.yashgaurkar.PgWatch)"]
        Win["PgwatchWindow\n(Connection Guard, 50/50 SQL & Grid,\nInspector, Sessions & History)"]
    end

    subgraph Core["pgwatch-core (crates/pg-core)"]
        Parser["SQL Splitter & Risk Guard\n(PostgreSqlDialect, $$...$$)"]
        Catalog["Catalog & Session Introspector\n(Schemas, Relations, Columns, Indexes, Locks)"]
        Query["Batched Text Executor & EXPLAIN\n(500-row batches, 10,000-row cap)"]
    end

    subgraph DB["PostgreSQL Server"]
        Pg["tokio-postgres Session\n(pg_catalog, EXPLAIN ANALYZE, pg_stat_activity)"]
    end

    Main --> App --> Win
    Win <--> Parser
    Win <--> Catalog
    Win <--> Query
    Catalog <--> Pg
    Query <--> Pg
```

---

## Repository Layout

```text
PgWatch/
├── Cargo.toml                  # Workspace manifest (. + crates/pg-core)
├── meson.build                 # Top-level Meson build configuration
├── crates/
│   └── pg-core/                # Headless Rust library (tokio-postgres, sqlparser, tokio)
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
    ├── icons/
    │   └── scalable/apps/me.yashgaurkar.PgWatch.svg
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
