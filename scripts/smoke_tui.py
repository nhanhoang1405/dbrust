#!/usr/bin/env python3
"""Exercise the real terminal application using only the Python standard library.

Run `cargo build` first, then `python3 scripts/smoke_tui.py` (Unix).
Uses an isolated config directory and an in-memory SQLite database.
"""
import base64
import fcntl
import os
from pathlib import Path
import pty
import select
import signal
import struct
import subprocess
import tempfile
import termios
import time
from terminal_screen import Screen

root = Path(__file__).resolve().parent.parent
with tempfile.TemporaryDirectory(prefix="dbrust-smoke-") as config:
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
    env = {**os.environ, "TERM": "xterm-256color", "XDG_CONFIG_HOME": config, "XDG_DATA_HOME": config + "/data"}
    for name in ("DBRUST_CLIPBOARD", "DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET"):
        env.pop(name, None)
    process = subprocess.Popen(
        [str(root / "target/debug/dbrust")],
        stdin=slave, stdout=slave, stderr=slave,
        env=env,
        start_new_session=True,
    )
    os.close(slave)
    output = bytearray()
    screen = Screen()

    def wait_for(text, timeout=8):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            ready, _, _ = select.select([master], [], [], 0.1)
            if ready:
                try:
                    chunk = os.read(master, 65536)
                except OSError:
                    break
                output.extend(chunk)
                screen.feed(chunk)
                # Respond to terminal cursor-position queries if requested.
                if b"\x1b[6n" in chunk:
                    os.write(master, b"\x1b[1;1R")
            found = text in output if isinstance(text, bytes) else text in screen.text
            if found:
                output.clear()
                return
            if process.poll() is not None:
                break
        raise AssertionError(f"Did not see {text!r}; process={process.poll()}; screen:\n{screen.text}")

    def click(column, row):
        os.write(master, f"\x1b[<0;{column};{row}M".encode())

    try:
        wait_for("Connection URL")
        os.write(master, b"\x1b[200~sqlite::memory:\x1b[201~\r")
        wait_for("SQL editor")
        wait_for("F5 Run")
        os.write(master, b"\x01\x0b\x1b[200~CREATE TABLE demo (id INTEGER, name TEXT);\nINSERT INTO demo VALUES (42, 'hello'), (43, 'world');\nSELECT * FROM demo;\x1b[201~")
        os.write(master, b"\x1b[15;2~")  # Shift+F5 runs every statement
        wait_for("2 rows")
        os.write(master, b"\x01\x1b[200~SELECT 'SELECT 99 AS copied_answer;' AS query_text;\x1b[201~\x1b[15~")
        wait_for("Cell [1, 1]: SELECT 99 AS copied_answer;")
        os.write(master, b"\t")  # Focus stays in the editor until Tab
        os.write(master, b"\x03")  # Ctrl+C copies the selected SQL result cell
        wait_for(b"\x1b]52;c;" + base64.b64encode(b"SELECT 99 AS copied_answer;") + b"\x1b\\")
        os.write(master, b"\x1b[Z\x01\x16")  # SQL editor, select all, Ctrl+V
        wait_for("Pasted from clipboard")
        click(73, 39)  # Run
        wait_for("Cell [1, 1]: 99")
        os.write(master, b"\tc")  # Copy menu for the results
        wait_for("Copy this row as CSV")
        os.write(master, b"to a file\r")
        wait_for("result.csv")
        export = Path(config, "rows.csv")
        os.write(master, b"\x01\x1b[200~" + str(export).encode() + b"\x1b[201~\r")
        wait_for("Exported 1 row to")
        assert export.read_text().splitlines()[1:] == ["99"]
        os.write(master, b"\x1b[Z")  # Back to the editor
        click(103, 39)  # Refresh
        wait_for("Table list refreshed.")
        os.write(master, b"\x1b[17~")  # F6: Columns
        wait_for("position")
        os.write(master, b"\x1b[<68;80;24M")  # Shift+wheel down over results
        os.write(master, b"\x1b5")  # Alt+5: DDL
        wait_for("definition")
        os.write(master, b"\t")  # Editor to Results
        os.write(master, b"\x1b[C\x1b[C\r")  # Full DDL cell
        wait_for("Full value")
        os.write(master, b"\r")  # Close full-value popup
        wait_for("SQL editor")
        history = Path(config, "dbrust", "connections.json")
        assert "sqlite::memory:" in history.read_text()
        click(116, 39)  # Help
        wait_for("Everywhere")
        os.write(master, b"\r")
        wait_for("SQL editor")
        click(86, 39)  # Connections
        wait_for("E edit")
        os.write(master, b"\x1b")
        wait_for("SQL editor")
        os.write(master, b"\x11")  # Ctrl+Q
        process.wait(timeout=5)
        assert process.returncode == 0
        [saved] = Path(config, "data", "dbrust", "connections").iterdir()
        for name in ("editor.sql", "history.jsonl"):
            assert "SELECT" in (saved / name).read_text(), name
            assert (saved / name).stat().st_mode & 0o777 == 0o600, name
        print("PASS: startup, bracketed paste, SQLite connection, multiline query, OSC 52 copy and fallback paste, F5, schema tabs, Shift+wheel, full-value popup, footer actions, CSV export, history, saved SQL, clean exit")
    finally:
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGTERM)
            process.wait(timeout=5)
        os.close(master)
