# PgWatch 1.1.0 Review & 1.2.0 Improvement Roadmap

**Project:** PgWatch\
**Current release reviewed:** 1.1.0\
**Roadmap target:** 1.2.0\
**Review basis:** Uploaded `pgwatch.zip` source snapshot, project
README, Cargo manifests, GTK UI files, Flatpak manifest, and the
supplied application screenshots.\
**Prepared:** 8 December 2026

------------------------------------------------------------------------

## 1. Purpose and scope

This document records the current strengths and limitations of PgWatch
1.1.0 and defines a practical improvement plan for PgWatch 1.2.0.

The goal is not to rewrite PgWatch or add features simply to make the
release look larger. The goal is to make the existing product more
dependable, scalable, understandable, and pleasant to use.

PgWatch already has a meaningful foundation:

-   A Rust application with a GTK4/libadwaita interface.
-   A separate PostgreSQL core crate.
-   A long-lived PostgreSQL session.
-   SQL execution, cancellation, query history, and result export.
-   Schema and relation browsing.
-   Table inspection, index inspection, and session/lock monitoring.
-   EXPLAIN (ANALYZE, BUFFERS).
-   SQL syntax highlighting and basic completion.
-   Connection, theme, and editor preferences.
-   Flatpak packaging and desktop integration.

The 1.2.0 release should strengthen these foundations before expanding
into advanced monitoring and analytics.

### Evidence and confidence labels

This review distinguishes source-confirmed behaviour from design
recommendations:

-   **Confirmed in source:** directly visible in the uploaded source
    snapshot.
-   **Visible in screenshot:** directly visible in the supplied PgWatch
    screenshots.
-   **Needs runtime verification:** source suggests a concern, but it
    should be reproduced with a running PostgreSQL server before
    changing architecture.
-   **Proposed:** a recommendation for 1.2.0, not a feature that
    currently exists.

The source archive was reviewed statically. This document does not claim
that the project was compiled, executed, or benchmarked during the
review. Verify behaviour with tests before treating every risk as a
reproduced runtime defect.

------------------------------------------------------------------------

# Part I --- PgWatch 1.1.0: Current state

## 2. What PgWatch 1.1.0 does well

### 2.1 Architecture and separation of concerns

**Strength: the PostgreSQL core is separated from the GTK interface.**

The repository contains a workspace with the main application and a
`pgwatch-core` crate. The core crate owns PostgreSQL connection and
query functionality, while the GTK application owns the desktop
interface.

This is a good architectural boundary because:

-   PostgreSQL operations can be tested independently of GTK widgets.
-   UI code does not need to construct SQL protocol operations directly.
-   Core behaviour can potentially be reused by a CLI or another
    frontend later.
-   Database-specific errors and data structures can be centralized.
-   The application can evolve without placing every responsibility in
    one UI module.

**Current limitation:** the boundary exists, but the UI still contains a
large amount of orchestration. `src/window.rs` is a large module and
handles many concerns: query execution, connection state, history,
sessions, schema browsing, dialogs, and rendering.

**1.2.0 direction:** preserve the core/UI split and gradually split UI
responsibilities into focused modules. Do not combine this cleanup with
a complete rewrite.

### 2.2 PostgreSQL session management

**Strength: PgWatch maintains a long-lived PostgreSQL session.**

The README describes support for multi-statement transactions, `SET`
parameters, temporary tables, and live query cancellation. The core uses
`tokio-postgres`, a shared Tokio runtime, and a session object.

This is useful because a database client should preserve session state
between statements. Users expect a `BEGIN`, a later statement, and a
`COMMIT` to operate in the same session.

**Current limitation:** the session's `Client` is protected by a shared
asynchronous mutex. Query execution, EXPLAIN, and session monitoring all
acquire that same mutex. A long-running query can therefore delay other
operations that need the same client.

**1.2.0 direction:** separate query execution from monitoring with a
dedicated monitoring connection. Keep transaction semantics explicit and
document which actions operate on the user's primary session.

### 2.3 Simple-query text results

**Strength: the application uses PostgreSQL's simple-query text protocol
for general SQL results.**

The core converts returned values to strings and represents SQL `NULL`
with `None`. This makes it practical to display many PostgreSQL types
without implementing a custom binary decoder for every type.

Benefits:

-   A straightforward representation for a desktop result grid.
-   `NULL` can be distinguished from an empty string.
-   Numeric, UUID, JSON, timestamp, and array values can be displayed as
    text.
-   The UI can use a relatively simple result model.

**Current limitation:** `simple_query()` returns its messages before the
application applies the configured row cap. The current loop stops
adding rows after the limit, but it does not prevent the protocol call
from buffering the returned result messages first.

This means the 10,000-row cap is a display/data-structure cap after
retrieval, not a reliable memory-protection mechanism during retrieval.

**1.2.0 direction:** introduce genuinely bounded result retrieval and a
clear result-fetching model. Select the implementation only after
evaluating transaction behaviour, cancellation, multiple statements, and
compatibility with the current session model.

### 2.4 Query cancellation

**Strength: PgWatch exposes a Cancel action and uses a PostgreSQL
cancellation token.**

This is an important capability for a query tool. Users need a way to
stop a query that is taking too long or returning an unexpectedly large
result.

**1.2.0 direction:**

-   Test cancellation during slow queries.
-   Test cancellation while fetching result batches.
-   Ensure cancellation does not leave the UI permanently in a running
    state.
-   Make the result status clearly indicate whether the query completed,
    failed, or was cancelled.
-   Ensure cancellation does not accidentally cancel an unrelated
    monitoring operation.

### 2.5 Destructive-query confirmation guard

**Strength: the core contains SQL parsing and risk-checking logic.**

The project uses `sqlparser` with the PostgreSQL dialect and includes a
destructive-query confirmation flow. A guard that warns before
potentially destructive operations can help prevent mistakes.

**Limitations and cautions:**

-   A parser for a subset of PostgreSQL syntax cannot be assumed to
    understand every valid PostgreSQL statement.
-   Unsupported syntax can produce false positives or false negatives
    depending on the guard's implementation.
-   Data-modifying statements embedded in CTEs and function calls with
    side effects deserve explicit tests.
-   A confirmation dialog is not a security boundary. PostgreSQL roles
    and permissions remain the real authorization mechanism.

**1.2.0 direction:** add a threat-oriented test suite for the guard.
Clearly explain that the guard is a user-safety aid, not a replacement
for database privileges, backups, or a read-only role.

### 2.6 Query history

**Strength: query history records executed SQL and EXPLAIN activity.**

The README describes timestamps, elapsed duration, status badges,
reloading a query into the editor, and password-literal redaction.

This improves workflow continuity and makes it easier to revisit
previous work.

**1.2.0 direction:**

-   Improve history readability and filtering.
-   Distinguish query text, execution status, duration, and result
    summary.
-   Preserve password redaction.
-   Consider whether history should persist between application
    launches; if added, make the storage and privacy behaviour explicit.
-   Avoid recording secrets or sensitive query parameters unnecessarily.

### 2.7 Schema and table browsing

**Strength: the sidebar presents schemas and relations in a compact
hierarchy.**

The current interface prioritizes user schemas and marks `pg_catalog` as
a system schema. It also provides search and one-click query actions for
tables and views.

This is a useful starting point for a native database browser.

**1.2.0 direction:**

-   Improve schema visibility controls.
-   Make system schemas discoverable without allowing them to overwhelm
    the default view.
-   Display useful relation metadata such as estimated row count and
    size where available.
-   Make table actions discoverable and consistent.
-   Keep search responsive for databases with many relations.

### 2.8 Table inspector

**Strength: the project includes a dedicated table-inspection
workflow.**

The core has data structures for columns, indexes, and relation
previews. This gives PgWatch a useful workflow beyond simply running
SQL.

**1.2.0 direction:**

-   Improve the presentation of columns, constraints, and indexes.
-   Show index uniqueness and primary-key status clearly.
-   Improve long-name handling and copy interactions.
-   Explain when preview rows are limited.
-   Add useful empty and error states when a table has no rows or
    metadata cannot be loaded.

### 2.9 Sessions and locks

**Strength: PgWatch queries PostgreSQL activity and blocking
information.**

The README describes `pg_stat_activity`, `pg_blocking_pids(pid)`, manual
refresh, and a three-second automatic refresh option.

This is a meaningful PostgreSQL-specific feature and a promising
differentiator.

**Current limitations:**

-   The monitor uses the same session/client mutex as query execution.
-   A long-running query can delay the monitoring request.
-   The three-second timer starts refresh work without an explicit
    in-flight guard.
-   Repeated slow refreshes may overlap or queue.
-   The current presentation should be evaluated for how clearly it
    explains blockers, blocked sessions, and wait events.

**1.2.0 direction:** use a dedicated monitoring connection, prevent
overlapping refreshes, and improve the lock presentation.

### 2.10 Native GNOME design and preferences

**Strength: PgWatch uses GTK4 and libadwaita rather than presenting a
generic web interface.**

The application includes:

-   Dark, light, and system appearance options.
-   A configurable SQL editor font size.
-   Native-style dialogs and preference rows.
-   A sidebar and a main workspace.
-   A compact status pill.
-   Keyboard shortcuts, including query execution.
-   An application icon, desktop entry, D-Bus service, and metainfo.

The screenshots show a consistent dark interface, teal accent, clear
connection state, and a readable SQL/result split.

**1.2.0 direction:** retain the native GNOME character. Improve
hierarchy, density, feedback, navigation, and accessibility rather than
adding decorative complexity.

### 2.11 Packaging and project metadata

**Strength: the repository includes a Flatpak manifest, desktop entry,
metainfo, icons, gettext scaffolding, and GPL licensing.**

This is a strong foundation for distribution.

**Potential cleanup identified in the snapshot:**

-   The desktop entry currently uses `Categories=Utility;` and
    `Keywords=GTK;`. Consider more appropriate categories and searchable
    keywords.
-   Verify that the Flatpak source bundle includes the referenced
    `cargo-sources.json`.
-   Verify metainfo screenshot requirements and release metadata before
    the next Flathub submission.
-   The installed GSettings schema file appears to contain no settings
    keys, while application preferences are stored through a custom INI
    file. Decide whether to use GSettings meaningfully or remove the
    unused schema.
-   Keep version numbers synchronized across Cargo manifests, metainfo,
    tags, and Flatpak manifest.

------------------------------------------------------------------------

## 3. PgWatch 1.1.0: Current cons and risks

This section ranks the problems by their potential impact.

### 3.1 Critical: result retrieval is not truly bounded

**Source-confirmed:** `execute_simple_text_query()` calls
`client.simple_query(sql).await?` and only then iterates through the
returned messages and stops adding rows after `max_rows`.

The application defines a core maximum of 10,000 rows. However, the
protocol call may already have materialized a much larger result before
that limit is applied.

**Why it matters:**

-   A query against a large table can consume substantial memory.
-   The application can become unresponsive or run out of memory.
-   A visible row cap can create a false sense of protection.
-   Users cannot rely on the cap as a resource-safety feature.

**Required 1.2.0 outcome:** fetching must be bounded during retrieval,
not only during rendering.

**Design options to investigate:**

1.  Server-side cursor with explicit transaction and bounded `FETCH`
    batches.
2.  Extended-protocol portal with controlled row fetching.
3.  Another `tokio-postgres`-compatible streaming strategy.

Before choosing, test:

-   Existing user transactions.
-   Autocommit behaviour.
-   Multi-statement input.
-   Cancellation.
-   Query errors.
-   Connection loss during fetching.
-   Cleanup after a partially consumed result.
-   Whether the user can continue using the same session afterward.

Do not silently wrap arbitrary user SQL in a transaction if that changes
its semantics.

### 3.2 High: result rendering is limited to 200 rows

**Source-confirmed:** the UI defines `MAX_GRID_RENDER_ROWS = 200`.
Result rendering uses GTK grid/label construction, and the status
message can indicate that only the first 200 rows are shown.

The core and UI limits have different purposes:

-   Core retrieval cap: up to 10,000 rows.
-   UI rendering cap: up to 200 rows.

**Why it matters:**

-   Users may assume the query returned only 200 rows.
-   The UI does not provide a natural way to browse the remaining
    fetched rows.
-   A large number of individual GTK widgets is not a scalable data-grid
    architecture.
-   Sorting, resizing, selection, and keyboard navigation become harder
    to maintain.

**Required 1.2.0 outcome:** a virtualized result view backed by a proper
list model.

**Proposed direction:** `GtkColumnView` with
`Gio.ListModel`/`Gio.ListStore` or an appropriate custom model. Keep the
model independent of the visual cell widgets.

The UI should clearly distinguish:

-   Rows returned by PostgreSQL.
-   Rows currently fetched by PgWatch.
-   Rows currently visible.
-   Whether more rows are available.
-   Whether a configured safety limit was reached.

### 3.3 Critical: query execution and monitoring share a connection lock

**Source-confirmed:** query execution, EXPLAIN, and session inspection
obtain the same `Arc<Mutex<Client>>`.

**Why it matters:**

-   A long query can delay the session monitor.
-   A lock wait can make the monitoring feature appear frozen.
-   The monitor may not be useful precisely when the user needs it most.
-   Background work can queue behind the shared client.

**Required 1.2.0 outcome:** use a separate, dedicated PostgreSQL
connection for monitoring.

The monitoring connection should:

-   Be created and closed with the primary connection lifecycle.
-   Use the same selected server/database and suitable credentials.
-   Have a clear failure state independent of the query connection.
-   Use a read-only monitoring role where possible.
-   Avoid running unnecessary queries when the Sessions & Locks view is
    not active, unless the user explicitly enables monitoring.

### 3.4 High: periodic monitoring has no in-flight guard

**Source-confirmed:** the three-second timer calls
`refresh_sessions_async()` repeatedly. The refresh function starts
background work but does not expose an explicit in-flight state that
prevents another refresh from starting.

**Why it matters:**

If a refresh takes longer than the interval, the application may start
another refresh before the previous one completes. This can create
unnecessary work and stale results.

**Required 1.2.0 outcome:**

-   Track whether a refresh is already running.
-   Skip a timer tick while a refresh is in flight.
-   Clear the in-flight state on success, error, cancellation, and
    worker failure.
-   Avoid updating the UI with an older result after a newer result.
-   Stop refresh work when the connection closes or the view is no
    longer relevant.

### 3.5 Critical: remembered password is stored in the INI file

**Source-confirmed:** settings serialization writes `conn_password` to
the custom settings file when Remember Password is enabled. The file
permissions are changed to `0600` after `std::fs::write()` succeeds.

**Why it matters:**

-   The password is stored as plaintext in the settings file.
-   Restrictive permissions reduce exposure but do not provide secret
    storage.
-   Permissions are applied after the file is written, leaving a window
    in which the file may have broader default permissions.
-   The application should not treat local file permissions as
    equivalent to an operating-system secret store.

**Required 1.2.0 outcome:** use a system secret service/portal
integration, such as an appropriate `oo7` integration, for remembered
passwords.

**Migration requirements:**

-   Read the old INI password only as part of a controlled migration.
-   Store it in the secret service.
-   Remove it from the INI file after successful migration.
-   Handle secret-service unavailability clearly.
-   Provide a way to forget a saved password.
-   Do not log passwords or include them in errors.
-   Do not silently discard a password when migration fails.

**Interim fallback:** if secure secret storage cannot be completed for
1.2.0, disable password persistence by default and explain the
limitation. Do not present plaintext storage as secure.

### 3.6 Critical: EXPLAIN can interfere with an existing transaction

**Source-confirmed:** the current EXPLAIN path sends `BEGIN READ ONLY`,
runs `EXPLAIN (ANALYZE, BUFFERS)`, and then sends `ROLLBACK` on the same
client.

PostgreSQL does not support nested transactions through repeated `BEGIN`
statements. If the user already has a transaction open, the extra
`BEGIN` does not create an independent nested transaction. A subsequent
`ROLLBACK` can therefore roll back the user's existing transaction.

**Why it matters:**

-   A user may lose uncommitted work.
-   The behaviour conflicts with the advertised long-lived session and
    transaction support.
-   The issue can be difficult to notice until a transaction is
    unexpectedly aborted.

**Required 1.2.0 outcome:** EXPLAIN must not silently roll back a
transaction owned by the user.

**Preferred design:** execute EXPLAIN on a separate short-lived
connection with explicitly documented transaction behaviour, or
implement carefully tested savepoint-aware handling where it is valid.

Do not assume a savepoint makes every EXPLAIN scenario safe. Test
transaction state, errors, cancellation, and read-only enforcement.

### 3.7 High: connection task termination is not reflected reliably in UI state

**Source-confirmed:** the PostgreSQL connection task logs an error with
`eprintln!` when it ends. The visible disconnected-state handler is
called from selected connection and schema-refresh paths.

**Risk:** if the connection task ends after initial connection, the UI
may continue showing a connected state until another operation detects
the failure.

**Required 1.2.0 outcome:**

-   Observe the connection task's termination.
-   Send a lifecycle event to the UI.
-   Update the connection badge and disable connection-dependent
    actions.
-   Stop monitoring timers.
-   Preserve the error reason without exposing credentials.
-   Offer a clear reconnect action.

### 3.8 High: SQL highlighting reparses the full buffer on every edit

**Source-confirmed:** the SQL editor connects the text buffer's
`changed` signal to `highlight_sql_buffer()`. The highlighter removes
all tags, reads the buffer, builds a character vector, and scans the
text again.

**Why it matters:**

-   Work increases with the size of the SQL buffer.
-   Repeated full-buffer scans can cause typing lag in large scripts.
-   Removing and reapplying all tags creates unnecessary work.
-   Maintaining a custom SQL lexer becomes increasingly complex as
    PostgreSQL syntax grows.

**Required 1.2.0 outcome:** evaluate GtkSourceView 5 and its SQL
language support.

If the project retains a custom highlighter, it should use incremental
or range-based updates and have tests for comments, quoted identifiers,
escaped strings, dollar-quoted strings, and PostgreSQL-specific syntax.

### 3.9 Medium-high: SQL completion is useful but limited

**Source-confirmed:** completion includes static SQL keywords and
functions, plus catalog-backed schema/relation information. The UI
describes it as "DataGrip-style" autocomplete.

**Limitations to address:**

-   Column completion is not yet equivalent to a database-aware editor.
-   Alias resolution is not established by the current static lists.
-   Completion context can be ambiguous in nested queries and joins.
-   A static function list cannot represent the full PostgreSQL function
    catalog.

**Required 1.2.0 outcome:** make completion more context-aware without
promising full IDE-level semantic analysis.

Suggested staged improvements:

1.  Complete schema names after schema-qualified contexts.
2.  Complete tables/views after `FROM`, `JOIN`, and related contexts.
3.  Complete columns after a table or alias is resolved.
4.  Support common aliases in simple queries.
5.  Rank suggestions by context and prefix.
6.  Show completion kind and schema/table origin.
7.  Keep keyboard navigation predictable.

### 3.10 Medium-high: result metadata and command feedback need improvement

The current result handling should be expanded to represent more than a
list of returned rows.

Important cases:

-   A `SELECT` that returns zero rows should still show its column
    headers.
-   `UPDATE`, `INSERT`, and `DELETE` should display command tags and
    affected-row counts.
-   Multiple statements should not leave the user with only an unclear
    final result.
-   Errors should identify which statement failed.
-   Query completion and result truncation should be distinguishable.

**Required 1.2.0 outcome:** introduce an explicit result model that
represents row results, command results, errors, and EXPLAIN output
separately.

### 3.11 Medium: risk guard needs adversarial tests and careful wording

Potential cases that deserve explicit tests include:

-   Data-modifying CTEs.
-   `DELETE` and `UPDATE` with broad predicates.
-   DDL that drops or alters objects.
-   Functions with side effects.
-   Statements the parser does not understand.
-   Multiple statements containing both safe and destructive operations.

The exact coverage of the current guard should be verified against the
implementation before declaring any particular case exploitable.

**Required 1.2.0 outcome:** a test matrix and honest UI copy. The guard
should be described as a confirmation aid, not a complete SQL security
system.

### 3.12 Medium: Session Read-Only Mode can be misunderstood

**Source-confirmed:** the application sets
`default_transaction_read_only = on` for the session when the option is
enabled.

This is a session setting, not a substitute for a PostgreSQL role with
read-only privileges. A user with sufficient privileges may be able to
change session/transaction settings.

**Required 1.2.0 outcome:**

-   Rename or describe the option as a session-level convenience.
-   Explain that database permissions remain authoritative.
-   Recommend a dedicated read-only PostgreSQL role for genuinely
    restricted access.
-   Do not label the connection as securely read-only solely because
    this setting is enabled.

### 3.13 Medium: TLS configuration and connection diagnostics

The current connection configuration supports `Prefer`, `Require`, and
`Disable` modes through `postgres-native-tls`.

Potential future improvements:

-   Explain certificate verification failures in plain language.
-   Consider a CA certificate option for self-managed servers.
-   Distinguish DNS, network, authentication, TLS, and
    database-selection failures.
-   Consider Unix-domain sockets if there is a clear local-user need.
-   Document Flatpak filesystem/network implications before implementing
    socket support.

Do not add an insecure "skip certificate verification" option as a quick
fix. If any trust override is ever considered, it must be explicit,
strongly warned, and carefully scoped.

### 3.14 Medium: code organization and diagnostics

Current cleanup opportunities:

-   `src/window.rs` contains many unrelated responsibilities.
-   `eprintln!` is used for connection-task errors.
-   The core crate manifest contains a leftover comment about workspace
    versioning.
-   The README's repository tree should be checked against the actual
    files.
-   The GSettings schema and custom settings storage strategy should be
    reconciled.
-   The project needs stronger automated tests and CI.

**Required 1.2.0 outcome:** improve module boundaries and structured
logging incrementally. Avoid a large refactor that delays correctness
fixes.

------------------------------------------------------------------------

# Part II --- PgWatch 1.2.0: Product goals

## 4. Release objectives

PgWatch 1.2.0 should focus on five outcomes:

1.  **Trustworthy sessions:** connection loss, cancellation, and
    transaction behaviour must be predictable.
2.  **Bounded query execution:** large results must not cause unbounded
    memory growth.
3.  **Scalable result browsing:** users must be able to navigate results
    without creating a widget for every cell.
4.  **Useful monitoring:** the monitor must remain responsive while
    queries execute.
5.  **A polished native workflow:** editor, results, navigation, and
    feedback should feel consistent and intentional.

### Non-goals for 1.2.0

To keep the release achievable, postpone these unless the core work
finishes early:

-   Full query-plan visualization with a graphical plan tree.
-   `pg_stat_statements` analytics dashboard.
-   Advanced index recommendation engine.
-   Full SQL IDE features such as complete semantic analysis and
    refactoring.
-   Extensive multi-server dashboarding.
-   Unix-socket support unless user testing demonstrates a clear need.
-   A complete redesign of every screen.

------------------------------------------------------------------------

## 5. Workstream A --- Reliability and connection lifecycle

### A1. Dedicated monitoring connection

**Problem:** query and monitoring operations contend for one client
mutex.

**Implementation direction:**

-   Introduce a monitoring session/connection owned separately from the
    query session.
-   Use it for `pg_stat_activity`, blocking information, and
    monitoring-only metadata.
-   Keep query execution and user transaction state on the primary
    session.
-   Define how credentials and SSL settings are shared without
    duplicating password handling.
-   Close both connections predictably when the user disconnects.

**Acceptance criteria:**

-   A long-running query does not prevent the Sessions & Locks view from
    refreshing.
-   Monitoring errors do not incorrectly mark the query connection as
    disconnected.
-   Disconnecting the main session closes or invalidates the monitoring
    session.
-   The UI reports query and monitor connectivity accurately.

### A2. Monitoring refresh coordinator

**Implementation direction:**

-   Add an in-flight flag or task handle.
-   Skip refresh ticks while a refresh is running.
-   Cancel or ignore stale results when the connection changes.
-   Stop periodic refresh when the view is closed or the user disables
    auto-refresh.
-   Keep the refresh interval configurable only if a real user need
    emerges.

**Acceptance criteria:**

-   No overlapping refresh requests for one monitor session.
-   No unbounded queue of refresh tasks.
-   Errors do not leave the monitor permanently stuck.
-   The UI displays the last successful refresh time.

### A3. Connection lifecycle state machine

Use explicit states instead of relying on a single boolean.

Suggested states:

-   Disconnected
-   Connecting
-   Connected
-   Reconnecting (only if automatic reconnect is implemented)
-   Connection lost
-   Disconnecting

The state model should define which actions are available in each state.

**Acceptance criteria:**

-   A server restart changes the UI to a disconnected/lost state.
-   The user receives a useful error message.
-   Query, inspector, and monitoring actions are disabled when
    unavailable.
-   Reconnecting does not leave stale schemas or results presented as
    current.

### A4. Structured logging and error classification

Replace scattered diagnostic printing with structured logging.

Classify errors where possible:

-   Network/connectivity
-   Authentication
-   TLS/certificate
-   Database unavailable
-   SQL execution
-   Cancellation
-   Worker/runtime
-   Monitoring-only

Never log passwords, connection strings containing passwords, or secret
values.

------------------------------------------------------------------------

## 6. Workstream B --- Query execution and result architecture

### B1. Bounded result fetching

This is one of the most important 1.2.0 engineering tasks.

**Goal:** do not retrieve an arbitrarily large result into memory before
applying the row cap.

**Design investigation:**

-   Evaluate server-side cursors and bounded `FETCH`.
-   Evaluate extended-protocol portal fetching.
-   Choose a model compatible with `tokio-postgres` and the current
    session requirements.
-   Define whether the first release fetches one fixed batch or supports
    "Load more".
-   Make cleanup reliable after errors and cancellation.

**Important design constraint:** arbitrary SQL can include
transaction-control statements, temporary objects, session settings, and
multiple statements. A cursor strategy that silently changes transaction
semantics is not acceptable.

**Recommended initial behaviour:**

-   Fetch an initial batch.
-   Display the fetched rows immediately.
-   Provide a clear Load More action if the implementation supports it
    safely.
-   Apply a configurable or fixed safety ceiling.
-   Indicate when the result has been truncated or more rows are
    available.
-   Allow the user to cancel ongoing retrieval.

**Acceptance criteria:**

-   A very large result does not require loading all rows into
    application memory.
-   Cancellation stops further fetching.
-   A fetch error is shown without leaving the connection unusable.
-   Transaction state is preserved according to documented semantics.
-   The UI reports exactly whether more rows are available or a safety
    cap was reached.

### B2. Result data model

Create a result representation that can describe different SQL outcomes.

Suggested conceptual variants:

-   `Rows`: column metadata plus fetched rows and fetch state.
-   `Command`: command tag and affected-row count.
-   `Explain`: plan output and execution metadata.
-   `Error`: statement-specific failure details.
-   `Empty`: a statement that completed without a row set or command
    detail.

This is a conceptual design; adapt it to the actual Rust types and
PostgreSQL protocol messages.

**Acceptance criteria:**

-   `SELECT` with zero rows still displays its column headers.
-   `UPDATE 5` and similar command tags are visible.
-   Errors identify the statement that failed.
-   Multiple statements have an understandable result-navigation model.
-   The status pill does not replace important result details.

### B3. Virtualized result grid

**Recommended GTK direction:** evaluate `GtkColumnView` with a
`Gio.ListModel`/`Gio.ListStore` or a custom list model.

**Required capabilities:**

-   Virtualized row presentation.
-   Column resizing.
-   Horizontal and vertical scrolling.
-   Clear column headers.
-   Copy cell and row.
-   Keyboard navigation.
-   Text selection where practical.
-   Sensible handling of `NULL`.
-   Truncation for extremely long cell values with a way to inspect the
    full value.
-   Consistent numeric and boolean alignment.
-   A visible row index, if it helps orientation.

**Acceptance criteria:**

-   The UI does not instantiate one permanent GTK widget for every
    result cell.
-   Several thousand locally available rows remain navigable without
    obvious UI stalls.
-   Large text values do not destroy the layout.
-   The grid remains usable at the minimum supported window size.

### B4. Result toolbar and export

Improve the result toolbar with:

-   Returned/fetched row count.
-   Column count.
-   Fetch status.
-   Copy selected cells/rows.
-   Copy as TSV.
-   Export CSV.
-   Optional export of all rows only if the fetch/export path is bounded
    and safe.
-   Clear result action.

Avoid presenting "Export all" if the application only has a partial
result in memory. Explain whether export uses fetched rows or performs a
separate complete export.

### B5. Multi-statement result navigation

The current UI iterates through statements and replaces the result panel
as each statement completes. This can make earlier results difficult to
inspect.

Possible 1.2.0 design:

-   A compact result tab or result selector for each statement.
-   Statement index and abbreviated SQL.
-   Success/error state.
-   Duration and affected-row count.
-   Preserve earlier results only within a defined memory budget.

If retaining every result is too expensive, state that clearly and
provide navigation to the result history instead.

------------------------------------------------------------------------

## 7. Workstream C --- EXPLAIN and transaction safety

### C1. Fix EXPLAIN transaction handling

**Priority:** critical.

Do not run a blanket `ROLLBACK` on the user's primary session after
issuing `BEGIN READ ONLY`.

Preferred options:

1.  Use a separate short-lived connection for EXPLAIN.
2.  Use carefully designed savepoint handling only where transaction
    state and PostgreSQL semantics make it safe.

Test:

-   EXPLAIN outside a transaction.
-   EXPLAIN while a user transaction is open.
-   EXPLAIN after an earlier statement has modified data in the
    transaction.
-   EXPLAIN failure.
-   Cancellation during EXPLAIN.
-   Connection loss during EXPLAIN.

**Acceptance criterion:** EXPLAIN never silently aborts or commits a
transaction owned by the user.

### C2. Improve EXPLAIN discoverability

The current screenshot shows EXPLAIN inside the SQL editor overflow
menu.

For 1.2.0:

-   Give EXPLAIN a visible, discoverable action near Run Query.
-   Consider a split button or a clearly labelled secondary action.
-   Keep the default action understandable.
-   Explain that `ANALYZE` actually executes the statement being
    explained.
-   Warn that EXPLAIN ANALYZE can have side effects if the statement
    performs writes or invokes side-effecting functions.
-   Do not imply that wrapping a query in a read-only transaction makes
    every possible operation harmless.

### C3. Improve plan presentation

For 1.2.0, retain readable text output as the dependable baseline.

Possible improvements:

-   Monospaced plan text.
-   Indentation preserved.
-   Copy plan action.
-   Search within plan.
-   Clear title and execution status.
-   Distinguish planning and execution information when available.

A parsed JSON plan tree with highlighted expensive nodes is a good
future feature, but it should not block the correctness work.

------------------------------------------------------------------------

# Part III --- PgWatch 1.2.0: UI/UX improvement specification

## 8. Design principles

The 1.2.0 interface should follow these principles:

1.  **Clarity over decoration:** the user should understand what is
    connected, what is running, and what result is being shown.
2.  **Native GNOME behaviour:** use libadwaita patterns, predictable
    dialogs, keyboard navigation, and accessible controls.
3.  **Consistent hierarchy:** primary actions, secondary actions, and
    destructive actions must be visually distinct.
4.  **Progressive disclosure:** advanced database information should be
    available without crowding the default workflow.
5.  **Honest status:** never imply that all rows are loaded, a monitor
    is current, or a connection is healthy when that is not known.
6.  **Keyboard-first workflow:** frequent SQL tasks should be possible
    without repeatedly reaching for the mouse.
7.  **Useful empty states:** empty screens should explain what the user
    can do next.
8.  **No false safety promises:** read-only and destructive-query
    controls must communicate their actual limits.

------------------------------------------------------------------------

## 9. Main application layout

### 9.1 Current layout

The supplied screenshot shows:

-   A left sidebar with connection, schemas, and tables/views.
-   A top navigation area with SQL Query, Table Inspector, Sessions &
    Locks, and History.
-   A Run Query button and overflow menu.
-   A large SQL editor.
-   A lower result area.
-   A connection/status pill.

This is a sensible overall layout. It should be refined rather than
replaced.

### 9.2 Proposed layout

Keep the three-part desktop structure:

**Left:** database navigation\
**Top/centre:** workspace navigation and query actions\
**Main:** editor and result workspace

Improvements:

-   Allow the sidebar to be resized.
-   Keep the sidebar width stable when changing workspace tabs.
-   Use a consistent spacing scale.
-   Align toolbar controls and status information.
-   Ensure the editor and result pane can be resized independently.
-   Preserve the user's preferred pane proportions during the session.
-   Avoid large empty visual regions when there is no result.

### 9.3 Sidebar improvements

#### Connection card

Show:

-   Connection name.
-   User and database.
-   Host and port in secondary text.
-   Connection state.
-   Read/write or session-read-only indicator, with honest wording.
-   A contextual menu for edit, disconnect, reconnect, and duplicate
    connection.

Visual states:

-   Connected.
-   Connecting.
-   Disconnected.
-   Connection lost.
-   Monitoring connection unavailable.

Do not use colour alone to communicate state. Include text and
accessible labels.

#### Schema browser

Improve the schema list:

-   Keep user schemas easy to find.
-   Keep system schemas visually distinct.
-   Add a "Show system schemas" toggle or filter.
-   Do not silently hide important schemas without explaining the
    filtering.
-   Make schema expansion/collapse obvious.
-   Display relation counts where practical.

#### Table and view rows

Each relation row should support:

-   Name.
-   Relation type (table, view, materialized view, etc.).
-   Size.
-   Estimated row count, if available and clearly marked as an estimate.
-   Quick query action.
-   Context menu for inspect, select sample rows, and copy qualified
    name.

Do not make every metadata field permanently visible if it makes the
sidebar too dense. Use secondary text or tooltips.

#### Sidebar search

Improve search to:

-   Search schemas and relations.
-   Highlight matched text.
-   Support keyboard focus and Escape-to-clear.
-   Preserve the selected item when possible.
-   Debounce filtering without perceptible lag.
-   Show a helpful no-results state.

------------------------------------------------------------------------

## 10. SQL editor redesign

The SQL editor is a central PgWatch workflow and deserves substantial
attention in 1.2.0.

### 10.1 Adopt GtkSourceView 5 if integration is practical

Evaluate GtkSourceView 5 for:

-   SQL syntax highlighting.
-   Line numbers.
-   Current-line highlighting.
-   Bracket matching.
-   Better text-buffer behaviour.
-   Undo/redo integration.
-   Language-aware editor features.
-   Theme integration.

Before adopting it, verify the library's availability in the GNOME
Flatpak runtime and the Rust bindings/API compatibility.

If integration introduces too much risk, improve the current editor
incrementally rather than blocking the release.

### 10.2 Editor visual hierarchy

Proposed editor elements:

-   Gutter with line numbers.
-   SQL text area.
-   Current-line highlight.
-   Subtle editor border.
-   Optional minimap only if it adds real value; do not add it by
    default.
-   Clear focus indication.
-   Consistent monospace font.
-   Configurable font size.
-   Theme-aware syntax palette.

Avoid excessive syntax colours. Use a small semantic palette:

  Token type     Visual treatment
  -------------- -------------------------------------
  SQL keywords   Strong accent/blue
  Strings        Green
  Numbers        Warm accent
  Functions      Purple or distinct secondary accent
  Identifiers    Neutral foreground
  Comments       Muted foreground
  Operators      Neutral or slightly emphasized
  Errors         Clear error underline/marker

The exact colours must remain readable in both light and dark themes and
should respect contrast requirements.

### 10.3 SQL highlighting correctness

Test at minimum:

-   `--` line comments.
-   `/* ... */` block comments.
-   Nested or repeated comment patterns where supported.
-   Single-quoted strings.
-   Escaped single quotes.
-   Double-quoted identifiers.
-   Dollar-quoted strings.
-   Numeric literals.
-   PostgreSQL casts (`::`).
-   JSON operators.
-   Common PostgreSQL keywords and types.

If using GtkSourceView's SQL language definition, verify
PostgreSQL-specific syntax and add a small custom layer only where
necessary.

### 10.4 Editor toolbar

Proposed toolbar:

-   Run Query --- primary action.
-   Explain --- visible secondary action.
-   Cancel --- appears while a query is running.
-   Clear --- secondary/overflow action.
-   More --- connection-safe or less frequent editor actions.

Keep keyboard shortcuts visible in tooltips or menu labels.

Suggested shortcuts to evaluate:

-   `Ctrl+Enter`: run selection or full editor buffer.
-   `Ctrl+Shift+Enter`: explain selection or full buffer.
-   `Ctrl+Space`: invoke completion.
-   `Ctrl+/`: toggle line comment, if implemented reliably.
-   `Ctrl+F`: find in editor.
-   `Escape`: close completion or dismiss transient editor UI.

Do not introduce shortcuts that conflict with GNOME or text editing
conventions without testing.

### 10.5 Editor status

Show concise contextual information:

-   Current line and column.
-   Selected text state.
-   Query running state.
-   Active connection name.
-   Optional statement count.

Do not fill the toolbar with low-value telemetry.

### 10.6 SQL completion UX

Improve the completion popover:

-   Keep it anchored near the caret.
-   Do not cover the current line unnecessarily.
-   Show icon/badge for keyword, table, schema, function, and column.
-   Show schema/table context for columns.
-   Highlight the matched prefix.
-   Support Up/Down, Tab/Enter, and Escape.
-   Avoid opening the popover when there are no useful suggestions.
-   Ensure completion does not steal focus unexpectedly.

Completion should be context-aware in stages. Do not claim full
DataGrip-equivalent completion unless alias and scope resolution
genuinely support that claim.

------------------------------------------------------------------------

## 11. Query execution feedback

### 11.1 Running state

When a query runs:

-   Change Run Query to a clear running state or show a progress
    indicator.
-   Display Cancel as the obvious action.
-   Keep the editor visible.
-   Prevent accidental duplicate execution unless parallel query
    execution is intentionally supported.
-   Show elapsed time.
-   Avoid blocking the entire application window.

### 11.2 Completion state

On completion, show:

-   Success or failure.
-   Duration.
-   Rows returned/fetched, where applicable.
-   Columns.
-   Affected rows for command statements.
-   Whether the result is partial or truncated.

Avoid vague labels such as "Done" when the result has important
qualifications.

### 11.3 Error state

Errors should be readable and actionable:

-   Clear error heading.
-   PostgreSQL error message.
-   Statement location or statement index where possible.
-   Copy error action.
-   Do not expose credentials.
-   Keep the SQL text available for correction.

Do not use repeated toast notifications as the only place for important
database errors. A persistent result/error panel is more useful.

------------------------------------------------------------------------

## 12. Result panel UX

### 12.1 Resizable editor/result split

The current editor and result panels are separated by a divider. Keep
this model, but improve it:

-   Make the divider easier to grab.
-   Preserve sensible minimum heights.
-   Allow the result panel to expand.
-   Consider a keyboard-accessible expand/collapse action.
-   Avoid forcing a 50/50 split when the user needs more editor space.

### 12.2 Result tabs or modes

Use a clear result area with appropriate modes:

-   Data
-   Messages
-   Explain

For multi-statement queries, use statement-level result navigation
within the result area.

Do not show tabs that are empty or irrelevant to the current statement.

### 12.3 Grid appearance

The result grid should have:

-   Distinct column headers.
-   Subtle row separators.
-   Alternating row backgrounds only if they improve readability.
-   Clear selected-cell and selected-row states.
-   Monospaced or tabular alignment for numeric values.
-   Right alignment for numeric columns where appropriate.
-   Left alignment for text.
-   A clear representation for SQL `NULL`, distinct from an empty
    string.
-   Horizontal scrolling for wide tables.
-   Sensible maximum cell width with a full-value inspection action.

### 12.4 Cell inspection

For long values, JSON, arrays, and text:

-   Provide a cell detail/popover or side panel.
-   Preserve whitespace where useful.
-   Offer copy value.
-   Clearly show `NULL`.
-   Avoid silently truncating copied content.

### 12.5 Empty result states

Differentiate:

-   No query has been run.
-   Query returned zero rows.
-   Statement completed without a result set.
-   Query was cancelled.
-   Query failed.
-   Result was truncated or more rows are available.

These are different states and should not share one generic empty
illustration.

### 12.6 Result export

The current screenshot shows Copy TSV and Export actions. Improve the
labels and feedback:

-   "Copy as TSV"
-   "Export CSV"
-   Show which rows are being exported.
-   If only fetched rows are exported, say so.
-   Confirm export completion.
-   Handle export errors visibly.
-   Keep the export action disabled when there is no exportable result.

------------------------------------------------------------------------

## 13. Table Inspector UX

The Table Inspector should make a table's structure understandable at a
glance.

Suggested sections:

1.  Overview
2.  Columns
3.  Indexes
4.  Preview

### Overview

Show:

-   Schema-qualified table name.
-   Relation type.
-   Estimated rows, if available.
-   Total size.
-   Owner, if available and useful.

### Columns

Show:

-   Column name.
-   Data type.
-   Nullable.
-   Default.
-   Primary-key indicator.

Improve long names and default expressions with tooltips or detail
views.

### Indexes

Show:

-   Index name.
-   Definition.
-   Unique indicator.
-   Primary indicator.
-   Associated columns when available.

### Preview

Show a limited preview and explain that it is a preview, not a complete
table export.

Add actions:

-   Open `SELECT` query in editor.
-   Copy qualified table name.
-   Refresh metadata.

------------------------------------------------------------------------

## 14. Sessions & Locks UX

This screen should become a useful diagnostic tool, not just a list of
activity rows.

### 14.1 Session list

Display relevant information:

-   PID.
-   User.
-   Database.
-   Application name.
-   Client address where available.
-   State.
-   Wait event.
-   Query duration.
-   Transaction age.
-   Query text preview.

Use a detail view for long SQL text instead of forcing every column into
the main table.

### 14.2 Lock information

Improve the distinction between:

-   Blocking session.
-   Blocked session.
-   Waiting session.
-   Idle session.
-   Active session.

Show the relationship between blockers and blocked processes. A future
lock tree can make this much easier to understand.

### 14.3 Refresh controls

Provide:

-   Manual Refresh.
-   Auto-refresh toggle.
-   Last refreshed time.
-   Refresh-in-progress state.
-   Clear message when monitoring is unavailable.

Do not show a fresh/healthy indicator if the most recent refresh failed.

### 14.4 Safety of session actions

If terminate/cancel backend actions are ever added:

-   Make them explicit and difficult to trigger accidentally.
-   Show PID, user, database, and query context.
-   Explain the difference between cancelling a query and terminating a
    backend.
-   Require confirmation for destructive session actions.
-   Respect PostgreSQL privileges.
-   Never imply that a user can terminate sessions they do not have
    permission to control.

For 1.2.0, focus on reliable observation before adding session
termination controls.

------------------------------------------------------------------------

## 15. Query History UX

Improve history with:

-   Search/filter by SQL text.
-   Filter by success/failure.
-   Duration.
-   Timestamp.
-   Statement type or result type where available.
-   Click to reload SQL into the editor.
-   Copy SQL.
-   Clear history with confirmation.
-   Clear distinction between query and EXPLAIN entries.

If history becomes persistent, provide a privacy-conscious retention
policy and a clear way to clear stored history.

Do not store passwords or secret parameters in history.

------------------------------------------------------------------------

## 16. Preferences and connection dialog

### 16.1 Preferences

Organize preferences into clear groups:

**Appearance** - System, light, dark.

**SQL editor** - Font family, if supported. - Font size. - Optional line
numbers. - Optional editor behaviour.

**Results** - Initial fetch batch size. - Display preferences. - Maximum
safety limit, if configurable.

**Monitoring** - Auto-refresh interval, if configurable. - Refresh only
while the relevant view is active.

Avoid exposing technical options before they are stable.

### 16.2 Connection dialog

Keep the existing useful fields:

-   Connection name.
-   Host.
-   Port.
-   Database.
-   Username.
-   Password.
-   Remember password.
-   SSL/TLS mode.
-   Session read-only convenience option.
-   Test Connection.

Improve the dialog with:

-   Clear field validation.
-   Show/hide password control.
-   Secret-service availability feedback.
-   Better connection-test progress and error explanations.
-   A visible distinction between Test Connection and Connect.
-   A clear statement of what Remember Password does.
-   A warning that session read-only mode is not a substitute for a
    read-only database role.

Do not persist the password to the INI file after the secret-store
migration.

------------------------------------------------------------------------

## 17. Empty states, loading states, and error states

Every major workspace should have intentional states.

### SQL Query

-   No query run yet.
-   Query running.
-   Query succeeded with rows.
-   Query succeeded with zero rows.
-   Command completed.
-   Query failed.
-   Query cancelled.
-   More rows available.
-   Result limit reached.

### Table Inspector

-   No table selected.
-   Loading metadata.
-   Table loaded.
-   Empty table.
-   Metadata unavailable.
-   Table no longer exists.

### Sessions & Locks

-   Not connected.
-   Connecting to monitor.
-   No sessions match filter.
-   Sessions loaded.
-   Refreshing.
-   Monitoring connection lost.
-   Permission denied.

### History

-   No history yet.
-   No search matches.
-   History loaded.
-   History unavailable.

Use concise copy that tells the user what happened and what they can do
next.

------------------------------------------------------------------------

## 18. Accessibility and interaction quality

For 1.2.0, test:

-   Keyboard-only navigation.
-   Focus visibility.
-   Screen-reader labels for icon-only buttons.
-   Tooltips for ambiguous actions.
-   Colour contrast in light and dark themes.
-   Text scaling.
-   Window resizing.
-   Long database/schema/table names.
-   Large SQL scripts.
-   Wide result sets.
-   Empty and error states.
-   High-DPI display behaviour.

Do not rely on red/green alone to communicate failure/success. Include
text and icons with accessible names.

------------------------------------------------------------------------

# Part IV --- Engineering quality and release process

## 19. Testing strategy

### 19.1 Core unit tests

Add tests for:

-   SQL statement splitting.
-   SQL risk guard.
-   Password redaction.
-   Result conversion and `NULL` handling.
-   Row-fetch limits.
-   Command-tag handling.
-   Error conversion.
-   Connection state transitions.

### 19.2 PostgreSQL integration tests

Use a real PostgreSQL service in CI.

Test:

-   Successful connection.
-   Authentication failure.
-   Missing database.
-   Query returning rows.
-   Query returning zero rows.
-   Query returning `NULL`.
-   Large result retrieval.
-   Bounded fetching.
-   Cancellation.
-   Multi-statement execution.
-   Transaction begin/commit/rollback.
-   EXPLAIN inside and outside a user transaction.
-   Connection loss during execution.
-   Monitoring while a long query runs.
-   Lock/blocking information.

### 19.3 UI tests and manual QA

Manual test matrix:

-   Dark theme.
-   Light theme.
-   System theme.
-   Small window.
-   Large window.
-   Keyboard-only workflow.
-   Large SQL buffer.
-   Long query.
-   Query cancellation.
-   Empty result.
-   Wide result.
-   Large result.
-   Disconnected server.
-   Invalid credentials.
-   Monitor connection failure.

### 19.4 Performance checks

Measure rather than guess:

-   Memory usage for large result sets.
-   Time to first visible rows.
-   UI responsiveness during fetching.
-   SQL editor typing latency on large scripts.
-   Monitoring refresh duration.
-   Result-grid scrolling performance.

Record a baseline before and after major changes.

------------------------------------------------------------------------

## 20. Packaging and distribution checklist

Before publishing 1.2.0:

-   [ ] Update root Cargo version.
-   [ ] Update `pgwatch-core` version consistently.
-   [ ] Update metainfo release version/date/notes.
-   [ ] Update Flatpak manifest tag.
-   [ ] Verify `cargo-sources.json` is present and reproducible.
-   [ ] Verify runtime and SDK compatibility.
-   [ ] Verify desktop categories and keywords.
-   [ ] Verify application icon and symbolic icon.
-   [ ] Verify screenshots and release metadata.
-   [ ] Verify licensing headers.
-   [ ] Verify translations/build.
-   [ ] Build and install the Flatpak locally.
-   [ ] Test launch from the desktop application grid.
-   [ ] Test database access inside the Flatpak sandbox.
-   [ ] Test secret-service access inside the Flatpak sandbox.
-   [ ] Test upgrades from 1.1.0 settings.
-   [ ] Test migration of remembered passwords.
-   [ ] Confirm no secrets are included in logs or exported diagnostics.

------------------------------------------------------------------------

# Part V --- Suggested implementation sequence

## 21. Milestone 1: Reliability first

**Goal:** make the current product trustworthy before adding more
visible features.

Tasks:

1.  Fix EXPLAIN transaction handling.
2.  Design and implement secure password storage.
3.  Add connection-task lifecycle observation.
4.  Introduce a dedicated monitoring connection.
5.  Add a monitoring in-flight guard.
6.  Improve error classification and logging.
7.  Add regression tests for the above.

**Exit criteria:** no known transaction rollback bug, no plaintext
password persistence in the new path, and monitoring is not blocked by
the query connection.

## 22. Milestone 2: Query/result architecture

**Goal:** make result handling safe and scalable.

Tasks:

1.  Design bounded fetching.
2.  Test cursor/portal approach against real PostgreSQL.
3.  Implement result types for rows, commands, errors, and EXPLAIN.
4.  Handle zero-row column metadata.
5.  Handle multi-statement results clearly.
6.  Implement a virtualized result model/view.
7.  Add Load More or a clearly explained safety cap.
8.  Add result export semantics and tests.

**Exit criteria:** large result retrieval is bounded, result metadata is
accurate, and the UI can navigate results without constructing a widget
for every cell.

## 23. Milestone 3: SQL editor improvements

**Goal:** improve daily SQL writing without destabilizing query
execution.

Tasks:

1.  Evaluate GtkSourceView 5 integration.
2.  Add line numbers and current-line highlighting.
3.  Improve syntax highlighting.
4.  Improve completion context.
5.  Add editor search.
6.  Add useful keyboard shortcuts.
7.  Test large scripts and theme switching.

**Exit criteria:** editor remains responsive with large SQL buffers and
completion behaves predictably.

## 24. Milestone 4: UI/UX refinement

**Goal:** make all major workflows understandable and consistent.

Tasks:

1.  Refine sidebar connection card.
2.  Improve schema/system-schema visibility.
3.  Improve result toolbar and grid.
4.  Improve EXPLAIN discoverability.
5.  Improve Table Inspector sections.
6.  Improve Sessions & Locks presentation.
7.  Improve History filtering and navigation.
8.  Improve empty/loading/error states.
9.  Test keyboard navigation, accessibility, and resizing.

**Exit criteria:** no major workflow has ambiguous status, missing
feedback, or an unexplained empty state.

## 25. Milestone 5: Release hardening

Tasks:

1.  Complete unit and integration tests.
2.  Run manual QA matrix.
3.  Measure result memory and editor responsiveness.
4.  Review security and secret handling.
5.  Verify Flatpak packaging.
6.  Update documentation and screenshots.
7.  Prepare release notes.
8.  Tag and publish 1.2.0 only after the acceptance criteria pass.

------------------------------------------------------------------------

## 26. Priority matrix

  ------------------------------------------------------------------------
  Priority                Work item                Reason
  ----------------------- ------------------------ -----------------------
  P0                      EXPLAIN transaction      Prevents loss of user
                          safety                   transaction work

  P0                      Secure                   Protects credentials
                          remembered-password      
                          storage                  

  P0                      Bounded result retrieval Prevents unbounded
                                                   result buffering

  P0                      Dedicated monitoring     Keeps monitoring useful
                          connection               during queries

  P1                      Monitoring in-flight     Prevents overlapping
                          guard                    refresh work

  P1                      Connection lifecycle     Avoids misleading
                          state                    connected state

  P1                      Virtualized result grid  Enables scalable result
                                                   browsing

  P1                      Correct result metadata  Improves query
                          and command tags         correctness and
                                                   feedback

  P1                      Integration tests        Prevents regressions in
                                                   database behaviour

  P2                      GtkSourceView            Improves editor quality
                          evaluation/integration   

  P2                      Context-aware completion Improves SQL workflow

  P2                      Sidebar and inspector    Improves navigation
                          refinement               

  P2                      Sessions & Locks UX      Improves diagnostics

  P2                      History improvements     Improves workflow
                                                   continuity

  P3                      Parsed EXPLAIN plan tree Advanced visualization

  P3                      `pg_stat_statements`     Advanced monitoring
                          analytics                

  P3                      Index usage insights     Advanced diagnostics

  P3                      Unix socket support      Add only with validated
                                                   demand
  ------------------------------------------------------------------------

------------------------------------------------------------------------

## 27. Definition of done for PgWatch 1.2.0

PgWatch 1.2.0 is ready when:

-   [ ] A user's open transaction is never silently rolled back by
    EXPLAIN.
-   [ ] Remembered passwords use the operating-system secret service, or
    password persistence is safely disabled.
-   [ ] Large query results are fetched in a bounded way.
-   [ ] The result grid uses a scalable model/view approach.
-   [ ] Zero-row queries still show column metadata.
-   [ ] Command statements show affected-row information.
-   [ ] Multi-statement outcomes are understandable.
-   [ ] Monitoring uses a separate connection.
-   [ ] Monitoring refreshes cannot overlap without control.
-   [ ] Connection loss is reflected in the UI.
-   [ ] SQL editor performance is acceptable for large scripts.
-   [ ] Main workflows have clear loading, success, empty, and error
    states.
-   [ ] Keyboard navigation works across the main workflows.
-   [ ] Core and PostgreSQL integration tests pass.
-   [ ] Flatpak builds and runs successfully.
-   [ ] Upgrade from 1.1.0 settings is tested.
-   [ ] Documentation and release metadata match the actual release.

------------------------------------------------------------------------

## 28. Final product direction

PgWatch should not try to become a clone of every large database IDE.

Its strongest product direction is a focused native PostgreSQL desktop
application with three connected pillars:

### Query

A reliable SQL editor, safe execution workflow, useful results, and
understandable EXPLAIN output.

### Inspect

A clear browser for schemas, relations, columns, indexes, and table
previews.

### Monitor

A responsive view of sessions, locks, blocking relationships, and
database activity.

These pillars complement one another. The query editor is not a
distraction from monitoring, and monitoring is not a reason to neglect
the query experience. The value comes from bringing all three into one
coherent, native application.

### Recommended 1.2.0 release focus

**Reliability → Bounded query results → Scalable result grid → Better
SQL editor → Cohesive UI/UX.**

Do not make 1.2.0 a feature-count release. Make it a quality release:
fewer surprising behaviours, better performance, clearer feedback, and a
more dependable PostgreSQL workflow.

------------------------------------------------------------------------

## Appendix A --- Source areas reviewed

The following areas in the uploaded source snapshot informed this
review:

-   `Cargo.toml`
-   `crates/pg-core/Cargo.toml`
-   `crates/pg-core/src/lib.rs`
-   `src/window.rs`
-   `src/window.ui`
-   `src/sql_editor.rs`
-   `src/settings.rs`
-   `src/application.rs`
-   `data/me.yashgaurkar.PgWatch.desktop.in`
-   `data/me.yashgaurkar.PgWatch.gschema.xml`
-   `data/me.yashgaurkar.PgWatch.metainfo.xml.in`
-   `me.yashgaurkar.PgWatch.json`
-   `README.md`

The source review was static. All runtime, performance, and packaging
acceptance criteria must be validated on a real build and PostgreSQL
instance.
