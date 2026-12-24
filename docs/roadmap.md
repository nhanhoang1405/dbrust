# Roadmap

dbrust is built first as a daily tool for its author. PostgreSQL comes first and Redis second; MySQL and SQLite get correctness fixes but do not drive new features. SQL features come before new Redis features.

Each step is one pull request that can be used and merged on its own.

1. **Correct values:** show the server's own text for every type, keep real NULLs and column types, and run CI against PostgreSQL, MySQL, MariaDB, and Redis.
2. **Bug fixes**
   - Opening a table never changes the SQL in the editor. A separate key copies the preview query there.
   - Finishing a query does not move focus away from the editor.
   - A failed query, or a last statement with no rows, does not leave older results on screen.
   - One unreadable history entry does not stop startup.
   - PostgreSQL materialized views are listed.
   - The help popup fits, and large Redis key lists do not use CPU while idle.
3. **Split `app.rs`:** the connection form, SQL workspace, Redis workspace, and popups become modules, with no behavior change.
4. **Connections**
   - Esc cancels a running query, and the first rows appear while the rest load.
   - After a dropped connection, dbrust reconnects and says what was lost. It never re-runs a query.
   - An open transaction is always visible.
   - Passwords stay in memory while connected, and in the OS keyring only for connections that opt in.
   - Saved connections can be named, edited, and deleted. `dbrust <url>` connects directly.
   - Production connections are read-only until writes are explicitly allowed for that session. This prevents accidents, not deliberate bypassing.
   - A remote connection without encryption shows a warning.
5. **Running and finding things**
   - F5 and Ctrl+Enter run the selection or the statement under the cursor. Shift+F5 runs everything.
   - Each result set has its own tab.
   - Ctrl+P lists every action, and `/` searches the focused panel.
   - Errors open in a scrollable view with the server's hint and position.
6. **Table browsing**
   - Previews sort, filter, and page on the server. Results of typed SQL do so locally and say so.
   - Columns fit their content, and Space shows a whole row vertically.
7. **Editor:** one saved buffer per connection, searchable history with pinned entries, syntax highlighting, and autocomplete for tables, columns, and keywords.
8. **Copy and export**
   - Copy rows as CSV, JSON, Markdown, or `INSERT`. Export CSV or JSON files.
   - Table previews can export the whole table. Typed SQL exports the loaded rows and warns if they were cut off.

Not planned for now: SSH tunnels, following foreign keys, a query plan viewer, editor tabs, Redis Cluster, and editing data in the grid.
