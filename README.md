# dbrust

An approachable Rust terminal database workbench, inspired by [Rainfrog](https://github.com/achristmascarl/rainfrog), [gobang](https://github.com/TaKO8Ki/gobang), and [Redis Insight](https://github.com/redis/RedisInsight). Navigate with arrows, Tab, Enter, and the mouse.

## Run

Requires Rust 1.88 or newer and a terminal of at least **55 × 26** characters. A larger terminal, such as 120 × 40, gives the editor and results more room.

```sh
cargo run --release --locked
```

Install directly from GitHub:

```sh
cargo install --git https://github.com/nhanhoang1405/dbrust --locked
dbrust
```

To install the executable from a local checkout:

```sh
cargo install --path . --locked
dbrust
```

Start without a database server using `sqlite::memory:` in the connection URL field.

## Connect

The startup screen always offers three methods. Use **F2**, click a method tab, or Tab to the method selector and use Left/Right.

- **Connection URL:** enter a PostgreSQL, MySQL, SQLite, Redis, Valkey, or KeyDB URL. The input is masked because URLs may contain passwords.
- **Manual fields:** driver, host, port, database, username, and password. Left/Right on the driver field cycles `postgres`, `mysql`, `sqlite`, `redis`, `rediss`, `valkey`, and `keydb`. Blank ports use 5432 for PostgreSQL or 3306 for MySQL, or 6379 for Redis-compatible servers. Redis Database is a nonnegative logical database number (default 0); username and password are optional. For SQLite, enter a file path or `:memory:` in Database; the other fields are ignored. Manual SQLite connections create the file if needed.
- **Recent connections:** choose a saved connection with Up/Down, then Enter or click Connect. E edits it and Delete removes it. The password is requested again unless it is in the system keyring.

`dbrust <url>` connects directly, and `dbrust <name>` opens a saved connection by its name. Leave the password out of the URL to keep it out of your shell history; dbrust asks for it when the connection is known to need one.

Each connection can have a name and three options. Tab to an option and press Space to change it:

- **Production:** the connection is read-only until you allow writes with Alt+W, which lasts until the connection ends. Its panels have a red border. PostgreSQL, MySQL, and SQLite enforce this in the session. For Redis, dbrust blocks every command that the server does not mark as reading data. This guards against accidents; SQL such as `SET TRANSACTION READ WRITE` can still lift it on purpose. Connecting again by URL keeps the option on, so turn it off with E.
- **Save password:** keep the password in the system keyring (Secret Service on Linux, Keychain on macOS, Credential Manager on Windows). It is stored after it has worked once.
- **Keep history:** on by default. Keeps the editor text and past queries of this connection on this computer; see [Saved SQL](#saved-sql).

When a server on another machine is reached without encryption, the editor shows `NOT ENCRYPTED`.

Tab and Shift+Tab move focus. Enter advances manual fields and connects from the last field or the Connect button. Click any field to place its cursor. Connections have a 15-second timeout.

URL examples:

```text
postgres://alice:password@localhost:5432/app
mysql://alice:password@localhost:3306/app
sqlite::memory:
sqlite://./example.db?mode=rwc
redis://localhost:6379/0
redis://default:password@localhost:6379/2
rediss://default:password@redis.example.com:6379/0
valkey://localhost:6379/0
keydb://localhost:6379/0
```

URL credentials must be percent-encoded. Manual fields accept literal credentials, including punctuation, spaces, and percent signs.

Successful connections are stored in the platform config directory, normally `~/.config/dbrust/connections.json` on Linux (respects `XDG_CONFIG_HOME`). All named connections and the 20 most recent unnamed ones are retained. Password components and password query parameters are removed before saving; Unix history files use mode `0600`. Usernames, database names, hosts, and other connection options are retained. Entries that dbrust cannot read are skipped and kept in the file; a file that is not valid JSON is renamed to `connections.json.invalid` at the next successful connection. Passwords stay in memory while you are connected, and in the system keyring only for connections with **Save password** on.

## Work with SQL

The workspace has a table browser, multiline SQL editor, results grid with schema tabs, and Run button. The mint border marks keyboard focus.

| Control | Action |
| --- | --- |
| Tab / Shift+Tab | Cycle Browser → Editor → Results, or reverse; Run is excluded |
| Arrows | Select tables/cells, or move the editor cursor |
| Enter on a table | View up to 1,000 rows and move to Results. The editor is not changed |
| E on a table | Add the table's preview query to the end of the editor |
| Enter in the editor | Insert a newline |
| Ctrl+P | Search and run every action, with its shortcut |
| F5 / Ctrl+Enter | Run the selection, or the statement at the cursor, from any panel |
| Shift+F5 | Run every statement in the editor |
| / | Search the table or key list; in results, type a condition for a table or filter the loaded rows |
| C in results | Copy rows or export them to a file |
| Space in results | Show the whole row, with JSON indented; Left/Right show other rows |
| S in results | Sort by the selected column: ascending, descending, original order |
| = in results | Keep only rows with the selected value |
| N / P in results | Next / previous page of a table |
| Ctrl+Space | Suggest tables, columns, and keywords; Tab accepts |
| Ctrl+R | Search past queries: Enter adds one to the editor, Tab pins it, Delete removes it |
| Ctrl+F | Find text in the editor; Enter and Up move between matches |
| [ and ] in results | Previous / next result |
| Enter in results | Open the full cell value, with wrapping and scrolling |
| Shift+arrows | Scroll the focused panel by 1 row or display column |
| Ctrl+arrows / Alt+arrows | Scroll by 10 rows or display columns |
| PageUp / PageDown | Scroll results by a page |
| Home / End in results | First cell / last row |
| Esc | Cancel running work (again drops the connection); otherwise focus Browser, close a popup, or return from connection switching |
| F2 | Open connection selection |
| Alt+W | Allow or block writes on a production connection |
| F3 | Refresh tables, or continue/rescan Redis keys |
| F4 in Redis | Name/type/expiry filters and TTL bounds |
| Ctrl+C / Ctrl+V | Copy current text/key/cell; paste into the active text field |
| Ctrl+A / Ctrl+Z / Ctrl+Y | Select all / undo / redo in a text field |
| F6 / Shift+F6 | Next / previous SQL table view |
| 1–5 outside editor / Alt+1–5 anywhere | Records / Columns / Indexes / Foreign keys / DDL |
| Left / Right in SQL Browser | Previous / next table view |
| F1 | Toggle help |
| Ctrl+Q | Quit |

Use Alt+arrows if your terminal intercepts Ctrl+arrows. Ctrl+Enter needs a terminal that supports the kitty keyboard protocol; F5 always works. The editor supports bracketed paste, Unicode, and undo/redo (Ctrl+Z / Ctrl+Y).

### Mouse

- Click a panel to focus it, a text field or SQL text to position its cursor, or a result cell to select it. Enter opens the full value viewer, where arrows, PageUp/PageDown, and the wheel scroll. Enter, Esc, or a click closes the viewer.
- Click a table or Redis key to open its preview. Click the schema tabs to switch table views. The bottom-right footer shows the keyboard shortcuts inside the Run, Connections, Refresh, and Help buttons.
- Scroll the panel under the pointer using the vertical wheel or horizontal wheel/trackpad events.
- Shift+wheel scrolls horizontally; Ctrl/Alt+wheel scrolls faster.
- Click a column header to sort by it.
- Click or drag either result scrollbar to jump through rows or columns.

The terminal must forward mouse events to the application. Some terminal emulators reserve modified wheel gestures for their own zoom or scrolling.

### Query behavior

PostgreSQL, MySQL, and SQLite use native SQLx connections. A persistent connection preserves session state and explicit transactions. Queries run asynchronously while the UI remains responsive, with one database operation at a time. SQL is submitted as written, including writes; no confirmation is added. A script runs one statement at a time and stops at the first error, so earlier statements stay applied. PostgreSQL would otherwise run several statements sent together as one transaction, so wrap a script in `BEGIN` and `COMMIT` when you need atomic changes. While a transaction is open, or has failed and needs a `ROLLBACK`, a badge on the editor says so. For MySQL this follows the statements you run, so transactions started by `autocommit=0` are not shown.

The first rows appear while the rest of a result loads. Esc cancels the running statement: PostgreSQL and MySQL receive the request over a second connection, so a connection pooler that shares server connections between clients is not suitable. Rows that already arrived stay visible. If the server does not answer, a second Esc drops the connection and opens a new one. Redis commands cannot be interrupted, so Esc only stops waiting for them. Cancelling does not undo changes that were already committed.

When the server closes the connection, dbrust reconnects and tells you what was lost, such as an open transaction, temporary tables, and session settings. It never runs a statement again by itself. The password stays in memory while you are connected so that it can do this.

F5 runs one statement: the one that contains the cursor, or the one before it when the cursor is between statements. Comments directly above a statement belong to it. For Redis, F5 runs the command on the current line.

Each query in a script opens its own result tab, up to the last 20, with at most 10,000 rows each. An error opens in its own tab and shows the server's message, the line and column when the server reports them, and its hint; Enter opens it in full and Ctrl+C copies it. After the display cap it keeps reading, and counting, rows so that the statement completes; press Esc to stop. Use SQL `LIMIT` to reduce server work and transfer volume.

### Table rows

Opening a table shows 1,000 rows at a time, ordered by its primary key. Sorting, conditions, and pages run on the server, so they cover the whole table. `/` opens the condition that follows `WHERE`, for example `status = 'paid' AND total > 100`, and Esc clears it. A table or view without a primary key has no fixed order, so its pages can overlap or miss rows; dbrust says so. E adds the query for the rows you see to the editor.

Results of your own SQL sort and filter only the rows that were loaded, and dbrust says that too.

Columns fit their content up to 40 characters, or more when there is room, with horizontal scrolling. The selected cell appears on the result panel's bottom border. Enter opens a scrollable full-value viewer.

### Suggestions

Suggestions for tables, columns, and keywords open after two letters or a `.`, or with Ctrl+Space. Columns come from the tables in the current statement, and `alias.` lists the columns of that table. Tab or a click accepts, Up and Down choose, and Esc closes the list; Enter always adds a line. Names are quoted when the database needs it. The names are read when you connect; refresh the table list with F3 after changing the schema.

### Saved SQL

Each connection keeps its own editor text. It is saved when you run something, switch connections, or quit, and within two seconds of typing. Two dbrust windows on the same connection share one text, and the last one to save wins.

Ctrl+R searches what you ran on this connection. The same text is listed once, with its latest run. The 1,000 most recent entries are kept, plus every pinned one. Statements that create or change a password are left out, as are Redis commands such as `AUTH`, `ACL`, and `CONFIG SET`, and scripts over 100 KB. The editor text is saved exactly as typed, including any password in it.

The files are in the platform data directory, normally `~/.local/share/dbrust/connections` on Linux (respects `XDG_DATA_HOME`), and only your user can read them. Turning off **Keep history** or deleting a connection stops saving but leaves existing files there; delete its folder to remove them.

### Values

Cells show the text the server sent, so arrays, intervals, network addresses, unsigned integers, and high-precision decimals appear exactly as stored. PostgreSQL booleans are written as `true` and `false`. SQLite integers, reals, and text follow the type stored in each value.

`NULL` is dimmed and italic in the grid, and the panel border reads `is NULL` when it is selected. The text `NULL` is shown like any other text. The border also shows the column type when the driver reports one.

Binary values are shown as hex: `\x…` in PostgreSQL and `0x…` elsewhere. The MySQL driver reports text with a `_bin` collation, including MariaDB JSON, as a binary type. In those columns, readable UTF-8 is shown as text and anything else as hex.

## Copy and paste

Ctrl+C copies the selected result cell, full opened value, selected key/table name, or editor/field selection. In a text field without a selection, it copies the whole field. Ctrl+A selects all text; dragging across SQL/command text selects part of it. Ctrl+V pastes into the active editor, connection field, filter, or value-search field. Multiline query text is preserved; single-line fields remove pasted line breaks. Paste replaces a selection and can be undone with Ctrl+Z (Ctrl+Y redoes it).

Ctrl+C sends text to the terminal's system clipboard using OSC 52 and keeps a copy inside dbrust. The terminal must allow OSC 52 clipboard writes. Ctrl+V uses the desktop clipboard when available and falls back to the internal copy. Set `DBRUST_CLIPBOARD=internal` to use only the internal clipboard. Terminal-managed paste (often Ctrl+Shift+V) also works in remote sessions. Ctrl+Q quits.

The same shortcuts work in PostgreSQL, MySQL, and SQLite: copy a result cell or table name, then Shift+Tab/Tab to the SQL editor and Ctrl+V. Query selections and multiline SQL can also be copied and pasted. The SQL terminal smoke test copies a query from a result cell, pastes it into the editor, and executes it.

### Copy rows and export files

C in the results lists every way to take rows out of dbrust:

- Copy the selected row, or all rows shown, as CSV, JSON, Markdown, or `INSERT` statements. `INSERT` uses the open table's name, or `table_name` for results of your own SQL.
- Export the rows shown to a file. A name ending in `.csv` or `.json` chooses the format, and `~/` stands for your home folder.
- Export the whole open table, with its condition and sorting. Rows go straight from the server to the file, so the table does not have to fit in memory. Esc cancels.

Rows are copied and exported in the order shown, after any local filter. dbrust says when they are only one page, a filtered part, or a result that was cut off at 10,000 rows. A file appears only once it is complete, and dbrust asks before replacing one.

In CSV, an empty field is NULL and `""` is an empty text. JSON keeps numbers digit for digit, and repeated column names get a number. Very large copies may not get through a remote terminal; export a file instead.

## Table schema views

Select a table and use F6, 1–5 outside the editor, Alt+1–5, or the clickable result tabs. Records previews data; Columns shows types, nullability, defaults, and available driver metadata; Indexes and Foreign keys show definitions or field mappings. DDL shows SQLite table/index/trigger SQL and MySQL `SHOW CREATE TABLE`. PostgreSQL DDL lists catalog-derived column and constraint definitions, including defaults, generated columns, and identities; it is an inspection view, not a complete schema export.

Schema browsing does not replace editor text. Empty metadata views keep their column headers.

## Redis, Valkey, and KeyDB

Standalone Redis-compatible connections use a key browser instead of tables and a Redis command editor instead of SQL. `redis://` is plaintext; `rediss://` uses TLS. `valkey://` and `keydb://` are plaintext aliases; use `rediss://` for TLS with any compatible server. Choose a database number in the connection form or URL. Sentinel and cluster routing are not implemented.

The browser uses `SCAN`, never `KEYS`, and deduplicates names. Each refresh performs at most 5 SCAN calls, using COUNT 200 as a hint, and retains at most 10,000 keys. F3 continues an unfinished scan; after completion it starts a fresh scan. Shift+F3 explicitly discards the scan and starts again. The toolbar distinguishes matched keys, SCAN-returned candidates, and the full database size; returned counts can include duplicates and do not measure all internally visited keys. F4 opens the filter form: combine a server-side glob MATCH pattern such as `users:*`, a server-side key-type filter, expiry state (any / persistent / expiring), and minimum/maximum TTL in whole seconds. TTL conditions use pipelined TYPE/PTTL metadata; they are applied to the scanned snapshot. Tab moves between controls, Left/Right changes type/expiry, Enter applies, and Esc cancels. Invalid TTL ranges keep the form open. The Clear/Reset control removes all filters. SCAN is not a snapshot, so keys may change or expire while browsing.

The Redis screen has a persistent pattern/type/expiry toolbar, a key browser with colored type labels and TTLs, a large value inspector, and a command editor below it. Clicking filter controls opens the same keyboard-accessible form. Empty states distinguish a completed scan with no matches from a partial scan that can continue.

- F6 toggles flat keys and namespace tree views (colon separator). Enter/click drills into a folder; Backspace in Browser moves up. Namespace grouping covers loaded keys, not the entire unseen database.
- F7 cycles sorting by name, type, or TTL; F8 reverses it. Persistent keys sort after expiring keys in ascending TTL order.
- F9 searches the loaded inspector rows, case-insensitively. A blank query restores them. This is a loaded-preview search, not a server-side full-keyspace value search.
- Pattern/type filters run on the server; expiry/TTL filters use metadata collected during the scan. Refresh/rescan updates those snapshots as keys expire or change.

Enter or click a key to view its type, TTL, and data. The inspector shows a type/TTL/length header, multiline JSON/text, and type-specific field/value, member/score, or stream-entry tables. Enter opens the complete loaded string preview or selected cell. Strings preview up to 64 KiB and pretty-print JSON when valid. Lists, hashes, sets, sorted sets, and streams preview up to 200 items, with an explicit limited-preview indicator. Collection SCAN counts are hints and may return a partial preview even for smaller collections. Binary key names and values are shown as hex; underlying key identities remain byte-safe even when displayed in the namespace browser. Enter on a value opens its full preview.

Execute one shell-quoted Redis command per line with F5, Ctrl+Enter, or a mouse click on Run:

```text
SET greeting 'hello world'
GET greeting
HSET user:1 name Alice role admin
EXPIRE user:1 3600
```

Responses are shown in the result grid. Writes execute directly; F3 refreshes the browser afterward. Quoting and incompatible commands are checked before a script starts, but a server error can still leave earlier writes applied. Redis responses have a 15-second timeout. Protocol/session-changing, transaction, and subscription commands are not supported in this editor; choose the logical database through Connections and use `redis-cli` for transactions and streaming subscriptions. Module-specific types can be inspected with commands; they do not yet have dedicated previews.

## Validate

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo build --locked
python3 scripts/smoke_tui.py
```

The Python smoke test uses a real Unix pseudo-terminal, an isolated config directory, and SQLite in memory. It exercises connection entry, bracketed paste, multiline SQL execution, function keys, history creation, CSV export, saved editor text, and clean exit.

Twenty-three server integration tests are explicitly ignored in the default run. Run them against dedicated test databases:

```sh
DBRUST_TEST_POSTGRES_URL='postgres://user:password@localhost/testdb' \
  cargo test postgres_ -- --ignored
DBRUST_TEST_MYSQL_URL='mysql://user:password@localhost/testdb' \
  cargo test mysql_ -- --ignored
DBRUST_TEST_REDIS_URL='redis://:password@localhost:6379/0' \
  cargo test redis_ -- --ignored
DBRUST_TEST_REDIS_URL='redis://:password@localhost:6379/0' \
  python3 scripts/smoke_redis_tui.py
```

SQLite, PostgreSQL 18, Redis 8, Valkey 8, MySQL 8.4, and MariaDB 11 have been exercised against real database engines. KeyDB uses the same standalone RESP path but has not been live-tested separately.

GitHub Actions runs these checks, both terminal smoke tests, and the server tests against PostgreSQL, MySQL, MariaDB, and Redis on every pull request.

Planned work is listed in [docs/roadmap.md](docs/roadmap.md).

## Code layout

- `src/main.rs`: terminal lifecycle and event loop.
- `src/app/mod.rs`: application shell: input routing, background work, and layout.
- `src/app/form.rs`, `tables.rs`, `redis_panel.rs`, `grid.rs`, `results.rs`, `popups.rs`: connection form, table list, Redis screens, result grid, result tabs, and popups.
- `src/app/actions.rs`, `picker.rs`: the action list and its searchable popup.
- `src/app/assist.rs`: syntax colors and the suggestion list. `src/complete.rs` finds the suggestions.
- `src/app/copy.rs`: the copy menu and the export form. `src/export.rs` writes the formats and files.
- `src/app/ui.rs`: colors and shared widgets. `src/app/tests.rs`: screen tests.
- `src/connection.rs`: URL construction, credential removal, and history persistence.
- `src/db.rs`: native database connections, schema listing, query streaming, value rendering, and integration tests.
- `src/preview.rs`: pages of a table, with sorting and conditions.
- `src/json.rs`: JSON indentation that keeps every value unchanged.
- `src/schema.rs`: driver-specific columns, indexes, foreign keys, and definitions.
- `src/session.rs`: cancellation, reconnecting, transaction state, and read-only access.
- `src/secrets.rs`: passwords in the system keyring.
- `src/storage.rs`: saved editor text and past queries.
- `src/sql.rs`: SQL tokenizer and statement splitter.
- `src/redis_db.rs`: bounded SCAN browser, pipelined metadata, typed previews, Redis commands, and integration tests.
- `src/redis_browser.rs`: key filters, TTL predicates, namespace grouping, and sorting.

The implementation follows standard Cargo layout and Rustfmt/Clippy defaults, using Ratatui, ratatui-textarea, Crossterm, SQLx, redis-rs, keyring, and arboard.

The Redis browser interaction design was informed by Redis Insight’s public `KeysHeader`, `KeysSummary`, and `KeyDetailsHeader` components; this TUI uses its own Rust implementation.
