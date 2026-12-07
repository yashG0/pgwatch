<div align="center">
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

## ✨ Features

- **Schema & Catalog Browsing:** Discovers schemas (`pg_namespace`) and relations (`pg_class`)—including tables, partitioned tables, views, and materialized views—alongside total relation sizes (`pg_total_relation_size`).
- **Relation Inspector:** Inspects column types, nullability, defaults, primary keys (`pg_attribute` / `pg_index`), index definitions (`pg_get_indexdef`), and text-mode row previews.
- **Text-Mode Grid & Safety Caps:** Streams query results in `500`-row batches up to a `10,000`-row UI cap (`truncated` flag) while preserving exact type formatting and distinguishing `NULL` from `""`.
- **SQL Editor & Destructive Guards:** Splits multi-statement scripts using `sqlparser` (`PostgreSqlDialect`) while preserving `$$...$$` dollar-quoted blocks, and prompts for confirmation via `AdwAlertDialog` on `DROP`, `TRUNCATE`, and unfiltered `DELETE` or `UPDATE` statements.
- **`EXPLAIN (ANALYZE, BUFFERS)`:** Runs execution plan analysis on queries and displays selectable plan output lines.
- **Live Sessions & Lock Monitoring:** Inspects `pg_stat_activity` and `pg_blocking_pids(pid)` on demand or via a 3-second auto-refresh toggle (with clean timer teardown) to spot active queries, wait events, and blocking PIDs.
- **Session Read-Only Mode:** Supports enabling `SET default_transaction_read_only = on` when connecting.

---

## 🏗️ Architecture

PgWatch separates database and SQL logic from the GTK4 / Libadwaita user interface:

```mermaid
flowchart LR
    subgraph UI["🖥️ GTK4 + Libadwaita Frontend (src/)"]
        App["AdwApplication\n(me.yashgaurkar.PgWatch)"]
        Win["PgwatchWindow\n(Split View, Inspector, SQL & Sessions)"]
    end

    subgraph Core["🦀 pgwatch-core (crates/pg-core)"]
        Parser["SQL Splitter & Risk Guard\n(PostgreSqlDialect, $$...$$)"]
        Catalog["Catalog & Session Introspector\n(Schemas, Relations, Columns, Indexes, Locks)"]
        Query["Batched Text Query & EXPLAIN\n(500-row batches, 10,000-row cap)"]
    end

    subgraph DB["🐘 PostgreSQL"]
        Pg["tokio-postgres Session\n(Catalog, EXPLAIN ANALYZE, pg_stat_activity)"]
    end

    App --> Win
    Win <--> Parser
    Win <--> Catalog
    Win <--> Query
    Catalog --> Pg
    Query --> Pg
```

---

## 📁 Repository Layout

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
    └── pgwatch.gresource.xml
```

---

## 🚀 Building & Running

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

## 📄 License

Licensed under the **GNU General Public License v3.0 or later** (`GPL-3.0-or-later`). See `COPYING` for details.