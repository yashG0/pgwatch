 <div align="center">
  <p align="center">
    <img src="data/icons/hicolor/scalable/apps/pgwatch-mark.svg" width="84" height="84" alt="PgWatch database monitoring logo" />
  </p>

  <h1>PgWatch</h1>
  <p><strong>A native PostgreSQL workspace for Linux.</strong></p>
  <p>Explore databases, write SQL, inspect query plans, monitor sessions and locks, and understand PostgreSQL performance.</p>

  <p>
    <img src="https://img.shields.io/badge/Version-1.3.4-blue" alt="Version 1.3.4" />
    <img src="https://img.shields.io/badge/Rust-Edition%202021-orange?logo=rust" alt="Rust" />
    <img src="https://img.shields.io/badge/PostgreSQL-tokio--postgres-336791?logo=postgresql&logoColor=white" alt="PostgreSQL" />
    <img src="https://img.shields.io/badge/GTK-4-4A86CF?logo=gtk" alt="GTK 4" />
    <img src="https://img.shields.io/badge/Libadwaita-GNOME-1C71D8?logo=gnome" alt="Libadwaita" />
    <img src="https://img.shields.io/badge/Build-Meson%20%2B%20Cargo-2EC27E" alt="Meson and Cargo" />
    <a href="COPYING"><img src="https://img.shields.io/badge/License-GPL--3.0--or--later-blue.svg" alt="GPL-3.0-or-later" /></a>
  </p>
</div>

---

## Workspace Preview

<p align="center">
  <img src="assets/images/01.png" alt="PgWatch SQL Editor and Database Workspace" width="100%" />
</p>
<p align="center">
  <img src="assets/images/02.png" alt="PgWatch Query Results and Table Grid" width="100%" />
</p>
<p align="center">
  <img src="assets/images/03.png" alt="PgWatch Data Explorer and Schema Inspection" width="100%" />
</p>

---
**PgWatch** (`me.yashgaurkar.PgWatch`) is a native Linux PostgreSQL client built with Rust, GTK4, Libadwaita, and Meson.

It provides an integrated workspace for SQL development, database exploration, query analysis, session monitoring, and PostgreSQL performance insights.

PgWatch is designed for the Linux desktop: a focused interface, native desktop integration, lightweight architecture, and clear presentation of database information.

---

## Features

### 1. SQL Editor & Query Execution

- Persistent PostgreSQL query sessions.
- Multi-statement transactions, temporary tables, and session-level `SET` parameters.
- Selection-aware query execution with `Ctrl+Enter`.
- Query cancellation while execution is in progress.
- Execution duration and query status feedback.
- Resizable editor and results split.
- Bundled JetBrains Mono font.
- EXPLAIN tools, sample SQL, and editor utilities.

### 2. Database Explorer & Table Inspector

- Browse PostgreSQL schemas and relations.
- Discover tables, partitioned tables, views, and materialized views.
- Search and navigate database objects.
- Inspect column names, data types, nullability, and defaults.
- Explore primary keys, constraints, and indexes.
- View relation sizes and estimated row counts.
- Preview table data with a bounded 100-row limit.
- Distinguish estimated statistics from exact query results.

### 3. Query Results Grid

- Virtualized GTK column-based results view.
- Resizable columns with compact numeric presentation.
- Distinguishes SQL `NULL` from empty values.
- Supports PostgreSQL types including UUID, numeric, timestamps, dates, JSONB, and arrays through text-mode results.
- Row selection and result copying.
- Export query results to CSV and JSON where supported by the current build.
- Bounded result fetching with truncation feedback.
- Loading, empty, and error states.

### 4. Sessions & Locks Monitoring

- Dedicated read-only monitoring connection.
- Inspect active PostgreSQL sessions through `pg_stat_activity`.
- View application names, database names, query duration, and wait events.
- Identify blocking and blocked sessions using `pg_blocking_pids()`.
- Manual refresh and configurable automatic refresh.
- Refresh only while the monitoring page is visible.
- Prevent overlapping monitoring requests.
- Keep monitoring independent of the main SQL execution session.

### 5. Query History

- Automatically record executed queries and EXPLAIN operations.
- Search and filter historical queries.
- Inspect SQL text, execution status, timestamps, and duration.
- Reload previous queries into the editor.
- Copy historical SQL.
- Clear history with confirmation.
- Redact recognized password literals before storing query history.

### 6. Query Plan Analysis

- Execute PostgreSQL `EXPLAIN` operations.
- Parse JSON execution plans into an expandable plan tree.
- Inspect plan nodes, scan and join strategies, and execution statistics where available.
- Compare estimated and actual row counts when using `EXPLAIN ANALYZE`.
- Highlight potentially expensive plan operations.
- Run EXPLAIN ANALYZE through an isolated connection to avoid interfering with the user's active transaction.

### 7. PostgreSQL Performance Insights

- Overview of PostgreSQL database statistics.
- Transaction and activity statistics.
- Cache hit information.
- Index usage observations.
- Index scan counts and related statistics where available.
- Identify potentially interesting performance patterns.
- Present estimated and cumulative statistics with appropriate context.

Performance observations are diagnostic information, not guaranteed optimization recommendations. PostgreSQL statistics depend on workload, permissions, and the statistics collection period.

### 8. Connection Management & Security

- PostgreSQL connection configuration.
- Connection testing and diagnostics.
- TLS modes: `Prefer`, `Require`, and `Disable`.
- Optional session read-only mode.
- Password storage through the system Secret Service/keyring integration.
- Categorized connection errors and SQLSTATE information where available.
- Separate query and monitoring connection lifecycles.
- Sensitive values excluded from structured connection logs.

### 9. Preferences & Linux Desktop Integration

- Native GTK4 and Libadwaita interface.
- Appearance preferences.
- SQL editor preferences.
- Query result preferences.
- Monitoring refresh configuration.
- Persisted application settings.
- Keyboard shortcuts and shortcut reference.
- Responsive navigation and workspace layout.
- Desktop application launcher and native Linux integration.

---

## Architecture

PgWatch separates database operations from the graphical interface through a dedicated core library.

```mermaid
flowchart TB
    subgraph UI["GTK4 + Libadwaita Frontend"]
        App["Application"]
        Window["Main Workspace"]
        Editor["SQL Editor & Results"]
        Explorer["Database Explorer"]
        Monitor["Sessions & Performance"]
        History["Query History"]
        Preferences["Preferences"]
    end

    subgraph Core["pgwatch-core"]
        Parser["SQL Parser & Risk Guard"]
        Session["Persistent Query Session"]
        MonitorConn["Read-only Monitor Connection"]
        Catalog["Catalog Introspection"]
        Explain["EXPLAIN Plan Processing"]
        Storage["Settings & History"]
    end

    subgraph DB["PostgreSQL"]
        Server["PostgreSQL Server"]
        Catalogs["System Catalogs"]
        Stats["Statistics & Activity Views"]
    end

    App --> Window
    Window --> Editor
    Window --> Explorer
    Window --> Monitor
    Window --> History
    Window --> Preferences

    Editor --> Parser
    Editor --> Session
    Explorer --> Catalog
    Monitor --> MonitorConn
    Monitor --> Stats
    History --> Storage
    Preferences --> Storage

    Session --> Server
    MonitorConn --> Server
    Catalog --> Catalogs
    Explain --> Server
```

### Technology Stack

| Component | Technology |
|---|---|
| Language | Rust |
| GUI | GTK4 |
| Desktop UI | Libadwaita |
| Database driver | tokio-postgres |
| TLS | postgres-native-tls |
| SQL parsing | sqlparser |
| Async runtime | Tokio |
| Build system | Meson + Cargo |
| Resources | GResources |
| Password storage | System Secret Service |

### Project Structure

```text
pgwatch/
├── Cargo.toml
├── Cargo.lock
├── meson.build
├── assets/images/
├── build-aux/
│   └── me.yashgaurkar.PgWatch.json
├── data/
│   ├── icons/
│   ├── me.yashgaurkar.PgWatch.desktop.in
│   ├── me.yashgaurkar.PgWatch.gschema.xml
│   ├── me.yashgaurkar.PgWatch.metainfo.xml.in
│   └── me.yashgaurkar.PgWatch.service.in
├── docs/
│   ├── PgWatch_1.2.0_Roadmap.md
│   └── PgWatch_Website_Plan.md
├── crates/
│   └── pg-core/
│       ├── Cargo.toml
│       └── src/lib.rs
└── src/
    ├── main.rs
    ├── application.rs
    ├── window.rs
    ├── window.ui
    ├── shortcuts-dialog.ui
    ├── explain.rs
    ├── format.rs
    ├── results.rs
    ├── secrets.rs
    ├── sessions.rs
    ├── settings.rs
    ├── sql_editor.rs
    ├── styles.rs
    ├── fonts/
    ├── icons/
    └── pgwatch.gresource.xml
```

---

## Building & Running

### Requirements

- Linux
- Rust toolchain
- Cargo
- Meson
- Ninja
- GTK4 development libraries
- Libadwaita development libraries
- PostgreSQL development/runtime dependencies required by the project

### Build

```bash
meson setup _build
meson compile -C _build
```

### Run

```bash
_build/src/pgwatch
```

### Run Core Tests

```bash
cargo test -p pgwatch-core
```

### Install System-Wide

```bash
sudo meson install -C _build
```

After installation, launch PgWatch using:

```bash
pgwatch
```

Or search for **PgWatch** in your application launcher.

### Development Workflow

After changing the source code:

```bash
meson compile -C _build
sudo meson install -C _build
```

---

## Design Philosophy

PgWatch is not intended to replicate the complexity of large database administration suites.

Its goals are:

- Keep the interface native to Linux desktops using GTK4 and Libadwaita.
- Make PostgreSQL information easy to inspect.
- Keep query execution and monitoring independent.
- Avoid unnecessary background database activity.
- Distinguish estimated statistics from exact results.
- Make potentially destructive SQL operations harder to execute accidentally.
- Keep the architecture modular and maintainable.

---

## License

PgWatch is licensed under the **GNU General Public License v3.0 or later** (`GPL-3.0-or-later`).

See [COPYING](COPYING) for details.
