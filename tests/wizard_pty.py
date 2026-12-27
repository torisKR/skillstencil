"""Unix terminal acceptance tests: python3 tests/wizard_pty.py path/to/skillstencil."""
import base64
import errno
import fcntl
import hashlib
import json
import os
from pathlib import Path
import pty
import re
import select
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time
import unittest

BIN = str(Path(sys.argv.pop(1)).resolve()) if len(sys.argv) > 1 else "skillstencil"


# DIAGNOSTIC ONLY — DO NOT MERGE. One existing synthetic long-page
# test opts in; record original bytes without changing its strict gate.
class LongPageTrace:
    RAW_CAP = 16 * 1024
    PIPE_CAP = 128 * 1024

    def __init__(self, fd, start):
        self.initial = self.flags(fd)
        self.start = start
        self.length = 0
        self.count = 0
        self.ends = bytearray(self.RAW_CAP // 8 + 1)
        self.ends[0] = 1

    @staticmethod
    def flags(fd):
        try:
            a = termios.tcgetattr(fd)
            return {"iflag": a[0], "oflag": a[1], "cflag": a[2], "lflag": a[3],
                    "ispeed": a[4], "ospeed": a[5],
                    "cc": [v.hex() if isinstance(v, bytes) else v for v in a[6]]}
        except Exception as error:
            return {"error": type(error).__name__}

    def record(self, length):
        self.count += 1
        self.length += length
        if self.length <= self.RAW_CAP:
            self.ends[self.length // 8] |= 1 << (self.length % 8)

    def bitmap(self):
        return bytes(self.ends[:min(self.length, self.RAW_CAP) // 8 + 1])

    @staticmethod
    def digest(data):
        return {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}

    @staticmethod
    def chunks(label, data):
        size = 3072
        count = (len(data) + size - 1) // size
        for i in range(count):
            print(f"PTY_LONG_BYTES {label} {i + 1}/{count} "
                  + base64.b64encode(data[i * size:(i + 1) * size]).decode("ascii"), flush=True)

    @staticmethod
    def difference(actual, expected):
        result = {"actual": LongPageTrace.digest(actual), "expected": LongPageTrace.digest(expected),
                  "exact": actual == expected}
        if actual != expected:
            first = next((i for i, (a, b) in enumerate(zip(actual, expected)) if a != b),
                         min(len(actual), len(expected)))
            lo = max(0, first - 64)
            result.update(first=first, window_start=lo,
                          actual_hex=actual[lo:first + 64].hex(),
                          expected_hex=expected[lo:first + 64].hex())
        return result

    @staticmethod
    def raw_index(raw, logical):
        if len(raw) > LongPageTrace.RAW_CAP or logical < 0:
            return None
        i = 0
        for _ in range(logical):
            if i >= len(raw):
                return None
            i += 2 if raw[i:i + 2] == b"\r\n" else 1
        return i

    def neighbors(self, raw_offset, raw_length):
        if raw_offset is None or self.start + self.length != raw_length:
            return None
        offset = raw_offset - self.start
        cap = min(self.length, self.RAW_CAP)
        if not 0 <= offset <= cap:
            return None
        present = lambda i: bool(self.ends[i // 8] & (1 << (i % 8)))
        before = next((i for i in range(offset, -1, -1) if present(i)), None)
        after = next((i for i in range(offset + 1, cap + 1) if present(i)), None)
        return {"previous": None if before is None else before + self.start,
                "next": None if after is None else after + self.start,
                "on_boundary": present(offset)}

    def transport(self, logical, final):
        mode = self.initial.get("oflag")
        if mode is None or mode != final.get("oflag"):
            return None
        if not mode & termios.OPOST:
            return logical
        if mode == (termios.OPOST | termios.ONLCR):
            return logical.replace(b"\n", b"\r\n")
        return None

    @staticmethod
    def sync_pipe(root):
        # This is an ordinary noninteractive preview, not a second wizard
        # or PTY attempt. Bound both pipe captures before appending to buffers.
        with subprocess.Popen([BIN, "sync"], cwd=root, stdin=subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as child:
            try:
                out, err = bytearray(), bytearray()
                buffers = {child.stdout.fileno(): (out, LongPageTrace.PIPE_CAP),
                           child.stderr.fileno(): (err, 4096)}
                deadline = time.monotonic() + 15
                while buffers:
                    wait = deadline - time.monotonic()
                    if wait <= 0:
                        raise TimeoutError("ordinary sync pipe timeout")
                    ready, _, _ = select.select(list(buffers), [], [], wait)
                    if not ready:
                        raise TimeoutError("ordinary sync pipe timeout")
                    for fd in ready:
                        data, cap = buffers[fd]
                        chunk = os.read(fd, min(65536, cap + 1 - len(data)))
                        if not chunk:
                            del buffers[fd]
                            continue
                        if len(data) + len(chunk) > cap:
                            raise ValueError("ordinary sync pipe cap exceeded")
                        data.extend(chunk)
                if child.wait(timeout=max(0.01, deadline - time.monotonic())) != 0 or err:
                    raise ValueError("unexpected ordinary sync pipe result")
                return bytes(out)
            finally:
                if child.poll() is None:
                    child.kill()
                    child.wait()

    @staticmethod
    def pipe_body(stdout):
        suffix = b"Preview: 2 change(s); nothing written. Repeat with --apply to write.\n"
        if not stdout.endswith(suffix):
            raise ValueError("unexpected target-only sync preview footer")
        body = stdout[:-len(suffix)]
        headers = list(re.finditer(rb"(?m)^(update   |current  )([^\n]+)\n", body))
        if [(m.group(1), m.group(2)) for m in headers] != [
            (b"update   ", b"AGENTS.md"), (b"update   ", b"CLAUDE.md"),
            (b"current  ", b".skillstencil/generated.tsv"),
        ] or headers[0].start() != 0 or headers[2].end() != len(body):
            raise ValueError("unexpected target-only sync sections")
        # Only the shared CLI's status spacing is different from wizard.
        return b"".join(b"update  " + m.group(2) + b"\n" + body[m.end():headers[i + 1].start()]
                        for i, m in enumerate(headers[:2]))

    @staticmethod
    def partition(body):
        # Independent scalar loop, not a second implementation calling Rust.
        pages, page, rows = [], bytearray(), 0
        for char in body.decode("utf-8", errors="strict"):
            data = char.encode("utf-8")
            if page and (len(page) + len(data) > 2048 or rows == 12):
                pages.append(bytes(page))
                page.clear()
                rows = 0
            page.extend(data)
            rows += char == "\n"
        if page:
            pages.append(bytes(page))
        return pages

    @staticmethod
    def frame(pages, index):
        payload = pages[index - 1]
        before = index > 1 and not pages[index - 2].endswith(b"\n")
        after = index < len(pages) and not payload.endswith(b"\n")
        header = (f"Page {index}/{len(pages)} ({len(payload)} bytes"
                  + (", continued from previous page" if before else "")
                  + (", continues on next page" if after else "") + "):\n").encode()
        verb = b"finish" if index == len(pages) else b"next"
        menu = b"\nPage review [Enter: " + verb + b", b: back, g N: seen, a: all, r: review menu, e: edit, q: cancel]:"
        framing = (b"" if payload.endswith(b"\n") else b"\n") + menu
        return header, payload, framing, before, after


class Terminal:
    def __init__(self, root, command=None, env=None, size=None):
        self.master, slave = pty.openpty()
        self.output = b""
        self.long_page_expected = None
        self.long_page_trace = None
        try:
            if size is not None:
                rows, columns = size
                fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", rows, columns, 0, 0))
            self.child = subprocess.Popen(command or [BIN], cwd=root, env=env,
                                          stdin=slave, stdout=slave, stderr=slave)
        finally:
            os.close(slave)

    def __enter__(self):
        return self

    def __exit__(self, *args):
        if self.child.poll() is None:
            self.child.kill()
        self.child.wait()
        os.close(self.master)

    def until(self, marker, timeout=5):
        deadline = time.monotonic() + timeout
        while marker.encode() not in self.output:
            wait = max(0.0, deadline - time.monotonic())
            if not select.select([self.master], [], [], wait)[0]:
                raise AssertionError(f"timeout: {marker!r}, {self.output!r}")
            try:
                chunk = os.read(self.master, 65536)
            except OSError as exc:
                if exc.errno != errno.EIO:
                    raise
                chunk = b""
            if not chunk:
                raise AssertionError(f"no {marker!r}: {self.output!r}")
            self.output += chunk
            if self.long_page_trace is not None:
                try:
                    self.long_page_trace.record(len(chunk))
                except Exception:
                    self.long_page_trace = None

    def start_long_page_trace(self, expected=None):
        try:
            if expected is not None:
                self.long_page_expected = expected if len(expected) <= LongPageTrace.PIPE_CAP else None
            self.long_page_trace = (LongPageTrace(self.master, len(self.output))
                                    if self.long_page_expected is not None else None)
        except Exception:
            self.long_page_trace = None

    def send(self, line):
        os.write(self.master, line.encode())

    def exit(self, code=0):
        assert self.child.wait(timeout=5) == code, self.output


def snapshot(root):
    return {p.relative_to(root): ("symlink", os.readlink(p)) if p.is_symlink()
            else p.read_bytes() if p.is_file() else None for p in root.rglob("*")}


class Wizard(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()

    def put(self, path, text):
        path = self.root / path
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(text.encode())

    def command(self, *args):
        result = subprocess.run([BIN, *args], cwd=self.root, capture_output=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout

    def start(self, session, rule):
        session.until("Rule (one line")
        session.send(rule + "\n")

    def preview(self, session, rule):
        self.start(session, rule)
        session.until("[y/N]")

    def test_adding_one_rule_does_not_preview_unchanged_rules_as_edits(self):
        kept = [f"Existing rule {i:02}." for i in range(40)]
        original = "# Project rules\n" + "".join(f"- {rule}\n" for rule in kept)
        self.put(".skillstencil/rules.md", original)
        self.put(".skillstencil/skills.tsv", "# No skills.\n")
        self.command("sync", "--apply")
        before = snapshot(self.root)
        added = "Review the saved game on a second launch."
        for apply in (False, True):
            with self.subTest(apply=apply), Terminal(self.root) as t:
                self.preview(t, added)
                rows = t.output.splitlines()
                self.assertEqual(rows.count(("+- " + added).encode()), 3)
                shown_as_edits = [r for r in rows if r.startswith((b"-- Existing rule", b"+- Existing rule"))]
                self.assertEqual(shown_as_edits, [], "unchanged rules should not appear as edits")
                self.assertEqual(sum(r.startswith(b"-<!-- skillstencil:rules:v1 ") for r in rows), 2)
                self.assertEqual(sum(r.startswith(b"+<!-- skillstencil:rules:v1 ") for r in rows), 2)
                self.assertEqual(snapshot(self.root), before)
                t.send("y\n" if apply else "\n")
                t.until("Applied 3 file change(s)" if apply else "Cancelled.")
                t.exit()
            if not apply:
                self.assertEqual(snapshot(self.root), before)
        expected = original + f"- {added}\n"
        self.assertEqual((self.root / ".skillstencil/rules.md").read_text(), expected)
        for name in ("AGENTS.md", "CLAUDE.md"):
            self.assertIn(expected, (self.root / name).read_text())
        self.command("doctor")

    def test_mixed_inventory_line_endings_visible_in_preview_and_file_review(self):
        self.put(".skillstencil/rules.md", "- Preserve handwritten notes.\n")
        self.put(".skillstencil/skills.tsv", "review-patch\tReview a patch.\n")
        self.put(".skillstencil/skills/review-patch.md", "Check the patch.\n")
        self.command("sync", "--apply")
        index = self.root / ".skillstencil/generated.tsv"
        normalized = index.read_bytes()
        index.write_bytes(normalized.replace(b"review-patch\n", b"review-patch\r\n"))
        before = snapshot(self.root)
        hunk = (b"  @@ from line 2 @@",
                b"-review-patch", b"  (line ending: CRLF)",
                b"+review-patch", b"  (line ending: LF)")
        for accept in (False, True):
            with self.subTest(accept=accept), Terminal(self.root, size=(12, 32)) as t:
                self.preview(t, "")
                self.assertIn(b"\n".join(hunk), b"\n".join(t.output.splitlines()))
                self.assertEqual(snapshot(self.root), before)
                t.output = b""
                t.send("v\n")
                t.until("File number (Enter: back):")
                self.assertIn(b"1. .skillstencil/generated.tsv", t.output)
                t.output = b""
                t.send("1\n")
                t.until("File number (Enter: back):")
                self.assertIn(b"\n".join(hunk), b"\n".join(t.output.splitlines()))
                self.assertEqual(snapshot(self.root), before)
                t.output = b""
                t.send("\n")
                t.until("Write 1 file? [y/N]")
                self.assertEqual(snapshot(self.root), before)
                t.send("y\n" if accept else "\n")
                t.until("Applied 1 file change(s)." if accept else "Cancelled.")
                t.exit()
            if not accept:
                self.assertEqual(snapshot(self.root), before)
        before[Path(".skillstencil/generated.tsv")] = normalized
        self.assertEqual(snapshot(self.root), before)
        self.command("doctor")

    def test_trailing_markdown_spaces_visible_in_preview_and_file_review(self):
        self.put(".skillstencil/rules.md", "Run tests.  \nRecord results.\n")
        self.put(".skillstencil/skills.tsv", "# Empty catalog.\n")
        self.command("sync", "--apply")
        self.put(".skillstencil/rules.md", "Run tests.\nRecord results.\n")
        before = snapshot(self.root)
        removed = b"-Run tests.  \n  (trailing spaces: 2)\n"
        added = b"+Run tests.\n"
        for accept in (False, True):
            with self.subTest(accept=accept), Terminal(self.root, size=(12, 32)) as t:
                self.preview(t, "")
                visible = t.output.replace(b"\r\n", b"\n")
                self.assertEqual(visible.count(removed), 2)
                self.assertEqual(visible.count(added), 2)
                self.assertEqual(snapshot(self.root), before)
                t.output = b""
                t.send("v\n")
                t.until("File number (Enter: back):")
                for number in (1, 2):
                    t.output = b""
                    t.send(f"{number}\n")
                    t.until("File number (Enter: back):")
                    visible = t.output.replace(b"\r\n", b"\n")
                    self.assertEqual(visible.count(removed), 1)
                    self.assertEqual(visible.count(added), 1)
                    self.assertEqual(snapshot(self.root), before)
                t.output = b""
                t.send("\n")
                t.until("Write 2 files? [y/N]")
                self.assertEqual(snapshot(self.root), before)
                t.send("y\n" if accept else "\n")
                t.until("Applied 2 file change(s)." if accept else "Cancelled.")
                t.exit()
            if not accept:
                self.assertEqual(snapshot(self.root), before)
        for name in ("AGENTS.md", "CLAUDE.md"):
            data = (self.root / name).read_bytes()
            self.assertIn(b"Run tests.\nRecord results.\n", data)
            self.assertNotIn(b"trailing spaces:", data)
            before[Path(name)] = data
        self.assertEqual(snapshot(self.root), before)
        self.command("doctor")

    def test_edit_replaces_the_draft_and_requires_a_fresh_confirmation(self):
        self.put("AGENTS.md", "Handwritten project notes.\n")
        original = snapshot(self.root)
        first, second, last = "List the pests.", "List the rests.", "실행한 테스트를 기록하세요."
        with Terminal(self.root) as t:
            self.preview(t, first)
            for command, discarded, replacement in (("e", first, second), ("EdIt", second, last)):
                self.assertIn(b"New draft: type e, then Enter.", t.output)
                self.assertEqual(snapshot(self.root), original)
                t.output = b""
                t.send(command + "\n")
                t.until("Replacement rule (one line; Enter to cancel):")
                self.assertEqual(snapshot(self.root), original)
                t.output = b""
                t.send(replacement + "\n")
                t.until("[y/N]")
                rows = t.output.splitlines()
                self.assertEqual(rows.count(("+- " + replacement).encode()), 3)
                self.assertNotIn(discarded.encode(), t.output)
                self.assertEqual(snapshot(self.root), original)
            t.send("YES\n")
            t.until("Applied 5 file change(s)")
            t.exit()
        for rel in (".skillstencil/rules.md", "AGENTS.md", "CLAUDE.md"):
            saved = (self.root / rel).read_text()
            self.assertIn("- " + last, saved.splitlines())
            self.assertNotIn(first, saved)
            self.assertNotIn(second, saved)
        self.assertTrue((self.root / "AGENTS.md").read_bytes().startswith(original[Path("AGENTS.md")]))
        self.command("doctor")

    def test_cancel_while_replacing_never_syncs_existing_drift(self):
        self.command("init", "--apply")
        self.command("sync", "--apply")
        self.put(".skillstencil/rules.md", "Keep this manual change unsynced.\n")
        original = snapshot(self.root)
        for stage, cancellation in (("replacement", "\n"), ("replacement", "\x04"),
                                    ("preview", "\n"), ("preview", "maybe\n"),
                                    ("preview", "\x04")):
            with self.subTest(stage=stage, cancellation=cancellation), Terminal(self.root) as t:
                self.preview(t, "")
                t.send("edit\n")
                t.until("Replacement rule (one line; Enter to cancel):")
                if stage == "preview":
                    t.output = b""
                    t.send("List the changes tested.\n")
                    t.until("[y/N]")
                self.assertEqual(snapshot(self.root), original)
                t.send(cancellation)
                t.until("Cancelled.")
                t.exit()
                self.assertEqual(snapshot(self.root), original)

    def test_first_run_enter_no_eof_and_interrupt_write_nothing(self):
        for cancel in ("\n", "n\n", "maybe\n", "\x04", None):
            with self.subTest(cancel=cancel), Terminal(self.root) as t:
                self.preview(t, "테스트 결과를 적어 주세요.")
                self.assertIn("+- 테스트 결과를 적어 주세요.".encode(), t.output)
                self.assertIn(b"create  CLAUDE.md", t.output)
                self.assertIn(b"Edit: .skillstencil/rules.md", t.output)
                self.assertIn(b"For Codex: AGENTS.md", t.output)
                self.assertIn(b"For Claude Code: CLAUDE.md", t.output)
                self.assertIn(b"This step installs no skills.", t.output)
                self.assertEqual(snapshot(self.root), {})
                if cancel is None:
                    t.child.send_signal(signal.SIGINT)
                    t.exit(-signal.SIGINT)
                else:
                    t.send(cancel)
                    t.until("Cancelled.")
                    t.exit()
                self.assertEqual(snapshot(self.root), {})

    def test_fix_only_the_catalog_cell_then_retry_the_wizard(self):
        self.command("init", "--apply")
        self.command("sync", "--apply")
        catalog = self.root / ".skillstencil/skills.tsv"
        private = b"PRIVATE_CATALOG_DESCRIPTION"
        catalog.write_bytes(b"# team skills\r\n\r\nreview-patch\t" + private + b" \r\n")
        broken = snapshot(self.root)
        rule = "List the device tested."
        with Terminal(self.root) as t:
            self.start(t, rule)
            t.until("remove leading or trailing whitespace")
            t.exit(2)
            self.assertIn(b".skillstencil/skills.tsv:3: invalid description (column 2)", t.output)
            self.assertNotIn(private, t.output)
            self.assertNotIn(b"[y/N]", t.output)
        self.assertEqual(snapshot(self.root), broken)

        # Fix the whitespace only. The next run previews normally and still needs consent.
        fixed = catalog.read_bytes().replace(private + b" \r\n", private + b"\r\n")
        catalog.write_bytes(fixed)
        before = snapshot(self.root)
        with Terminal(self.root) as t:
            self.preview(t, rule)
            self.assertEqual(snapshot(self.root), before)
            t.send("\n")
            t.until("Cancelled.")
            t.exit()
        self.assertEqual(snapshot(self.root), before)
        with Terminal(self.root) as t:
            self.preview(t, rule)
            t.send("y\n")
            t.until("Applied ")
            t.exit()
        self.command("doctor")
        self.assertEqual(catalog.read_bytes(), fixed)
        for target in ("AGENTS.md", "CLAUDE.md"):
            self.assertIn(rule.encode(), (self.root / target).read_bytes())

    def test_first_run_footer_fits_a_narrow_terminal_and_enter_still_cancels(self):
        for columns in (32, 40):
            with self.subTest(columns=columns), Terminal(self.root, size=(12, columns)) as t:
                self.preview(t, "List the tests you ran.")
                rows = t.output.splitlines()
                source = rows.index(b"Edit: .skillstencil/rules.md")
                footer = [row.rstrip() for row in rows[source:]]
                self.assertIn(b"For Codex: AGENTS.md", footer)
                self.assertIn(b"For Claude Code: CLAUDE.md", footer)
                self.assertIn(b"This step installs no skills.", footer)
                self.assertIn(b"New draft: type e, then Enter.", footer)
                self.assertIn(b"Write: type y, then Enter.", footer)
                self.assertIn(b"Cancel: press Enter alone.", footer)
                self.assertEqual(footer[-1], b"Write 5 files? [y/N]")
                self.assertLessEqual(len(footer), 12)
                self.assertTrue(all(len(row) <= columns for row in rows[source:]))
                self.assertEqual(snapshot(self.root), {})
                t.send("\n")
                t.until("Cancelled.")
                t.exit()
                self.assertEqual(snapshot(self.root), {})

    def test_existing_project_footer_counts_only_changed_files(self):
        self.command("init", "--apply")
        self.command("sync", "--apply")
        generated = self.root / "CLAUDE.md"
        original = generated.read_bytes()
        generated.unlink()  # Omit one generated copy in this disposable fixture.
        before = snapshot(self.root)
        with Terminal(self.root, size=(12, 32)) as t:
            self.preview(t, "")
            self.assertIn(b"Write: type y, then Enter.", t.output)
            self.assertIn(b"Cancel: press Enter alone.", t.output)
            self.assertEqual(t.output.splitlines()[-1].rstrip(), b"Write 1 file? [y/N]")
            self.assertNotIn(b"This step installs no skills.", t.output)
            self.assertEqual(snapshot(self.root), before)
            t.send("y\n")
            t.until("Applied 1 file change(s)")
            t.exit()
        self.assertEqual(generated.read_bytes(), original)
        self.command("doctor")

    def test_view_one_file_at_a_time_before_deciding(self):
        rule = "State which tests ran."
        names = [".skillstencil/rules.md", ".skillstencil/skills.tsv", "AGENTS.md",
                 "CLAUDE.md", ".skillstencil/generated.tsv"]
        for columns in (32, 40, 80):
            with self.subTest(columns=columns), Terminal(self.root, size=(12, columns)) as t:
                self.preview(t, rule)
                preview = t.output.splitlines()
                headers = [i for i, row in enumerate(preview) if row.startswith(b"create  ")]
                paths = [preview[i].removeprefix(b"create  ").decode() for i in headers]
                self.assertEqual(set(paths), set(names))
                self.assertNotIn(preview[headers[0]], preview[-12:])
                expected = {}
                for i, path in enumerate(paths):
                    end = headers[i + 1] if i + 1 < len(headers) else preview.index(b"Edit: .skillstencil/rules.md") - 1
                    expected[path] = preview[headers[i]:end]
                t.output = b""
                t.send("V\n")
                t.until("File number (Enter: back):")
                for i, path in enumerate(paths, 1):
                    self.assertIn(f"{i}. {path}".encode(), t.output)
                for entry in ("0", "999", "y", "nonsense"):
                    t.output = b""
                    t.send(entry + "\n")
                    t.until("Choose a listed file number.")
                    t.until("File number (Enter: back):")
                    self.assertNotIn(b"[y/N]", t.output)
                    self.assertEqual(snapshot(self.root), {})
                for index in (1, len(paths), 2, 3, 4, 1):
                    t.output = b""
                    t.send(f"{index}\n")
                    t.until("File number (Enter: back):")
                    rows = t.output.splitlines()
                    path = paths[index - 1]
                    start = rows.index(f"create  {path}".encode())
                    self.assertEqual(rows[start:start + len(expected[path])], expected[path])
                    self.assertNotIn(b"1. .skillstencil/rules.md", t.output)
                    if index == 1:
                        self.assertIn(b"create  .skillstencil/rules.md", rows[-6:])
                    self.assertEqual(sum(r.startswith(b"create  ") for r in rows), 1)
                    self.assertNotIn(b"[y/N]", t.output)
                    self.assertEqual(snapshot(self.root), {})
                t.output = b""
                t.send("L\n")
                t.until("File number (Enter: back):")
                for i, path in enumerate(paths, 1):
                    self.assertIn(f"{i}. {path}".encode(), t.output)
                t.output = b""
                t.send("\n")
                t.until("Write 5 files? [y/N]")
                self.assertIn(b"View files: v; find: v TEXT.", t.output)
                t.send("\n")
                t.until("Cancelled. Nothing written.")
                t.exit()
                self.assertEqual(snapshot(self.root), {})

    def test_find_paths_in_large_preview_preserves_original_numbers(self):
        # A valid maximum-size catalog can produce 132 changed file paths.
        self.put(".skillstencil/rules.md", "# Project rules\n- Read the test notes.\n")
        ids = [f"review-{i:02}" for i in range(64)]
        self.put(".skillstencil/skills.tsv", "".join(f"{i}\tReview test notes.\n" for i in ids))
        for skill in ids:
            self.put(f".skillstencil/skills/{skill}.md", f"Read notes for {skill}.\n")
        before = snapshot(self.root)
        with Terminal(self.root, size=(12, 32)) as t:
            self.start(t, "List the test results.")
            t.until("Review first [a/p/v/m/e/N]:")
            self.assertIn(b"Preview: 132 file change(s).", t.output)
            self.assertNotIn(b"[y/N]", t.output)
            self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("v\n")
            t.until("File number (Enter: back):")
            t.output = b""
            t.send("l\n")
            t.until("File number (Enter: back):")
            numbered = [row for row in t.output.splitlines()
                        if row.partition(b". ")[0].isdigit()]
            self.assertEqual(len(numbered), 132)
            self.assertIn(b"f TEXT: find; l: list; n: cancel", t.output)
            desired = [row for row in numbered if b"/review-31/" in row]
            self.assertEqual(len(desired), 2)
            self.assertNotIn(desired[0], t.output.splitlines()[-12:])
            for command, expected in (
                ("f ReViEw-31", desired),
                (r"FIND .AGENTS\skills\review-31", desired[:1]),
                ("f 테스트", []),
                ("f nonexistent", []),
            ):
                with self.subTest(command=command):
                    t.output = b""
                    t.send(command + "\n")
                    t.until("File number (Enter: back):")
                    shown = [row for row in t.output.splitlines()
                             if row.partition(b". ")[0].isdigit()]
                    self.assertEqual(shown, expected)
                    self.assertIn(b"Matching paths (same numbers):", t.output)
                    if not expected:
                        self.assertIn(b"No matching paths.", t.output)
                        self.assertIn(b"Try f TEXT or l for all.", t.output)
                    self.assertNotIn(b"[y/N]", t.output)
                    self.assertEqual(snapshot(self.root), before)
            for invalid, message in (("f", "Enter f TEXT"), ("y", "Choose a listed file number.")):
                t.output = b""
                t.send(invalid + "\n")
                t.until("File number (Enter: back):")
                self.assertIn(message.encode(), t.output)
                self.assertNotIn(b"[y/N]", t.output)
                self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("l\n")
            t.until("File number (Enter: back):")
            shown = [row for row in t.output.splitlines() if row.partition(b". ")[0].isdigit()]
            self.assertEqual(shown, numbered)
            t.output = b""
            t.send("f review-31\n")
            t.until("File number (Enter: back):")
            for row in desired:
                index, path = row.split(b". ", 1)
                t.output = b""
                t.send(index.decode() + "\n")
                t.until("File number (Enter: back):")
                self.assertIn(b"create  " + path, t.output)
                self.assertIn(b"Read notes for review-31.", t.output)
                self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("n\n")
            t.until("Cancelled. Nothing written.")
            t.exit()
        self.assertEqual(snapshot(self.root), before)

    def test_direct_filter_from_large_review_menus_preserves_numbers_and_consent(self):
        original = self.large_plan_fixture(64)
        before = snapshot(self.root)
        rule = "Review the exact generated patch."
        expected = self.capture_full_patch(rule, 132)
        blocks = self.diff_blocks(expected)
        numbered = [f"{i}. ".encode() + block[0].split(b"  ", 1)[1]
                    for i, block in enumerate(blocks, 1)]
        desired = [row for row in numbered if b"/review-31/" in row]
        self.assertEqual(len(numbered), 132)
        self.assertEqual(len(desired), 2)

        def shown_files(t):
            return [row for row in t.output.splitlines()
                    if row.partition(b". ")[0].isdigit()]

        with Terminal(self.root, size=(12, 32)) as t:
            self.start(t, rule)
            t.until(self.PAGING_SUMMARY)
            self.assertIn(b"View files: v; find: v TEXT.", t.output)
            for command, wanted in (
                ("V   ReViEw-31", desired),
                (r"VIEW .AGENTS\skills\review-31", desired[:1]),
                ("v nonexistent", []),
                ("v yes", []),
            ):
                t.output = b""
                t.send(command + "\n")
                t.until("File number (Enter: back):")
                self.assertIn(b"Matching paths (same numbers):", t.output)
                self.assertNotIn(b"Read-only file review:", t.output)
                self.assertEqual(shown_files(t), wanted)
                self.assertNotIn(b"[y/N]", t.output)
                self.assertEqual(snapshot(self.root), before)
                if not wanted:
                    self.assertIn(b"No matching paths.", t.output)
                    # A failed direct filter stays in read-only review; refine it.
                    t.output = b""
                    t.send("f REVIEW-31\n")
                    t.until("File number (Enter: back):")
                    self.assertEqual(shown_files(t), desired)
                t.output = b""
                t.send("yes\n")
                t.until("Choose a listed file number.")
                t.until("File number (Enter: back):")
                self.assertEqual(snapshot(self.root), before)
                self.assertNotIn(b"[y/N]", t.output)
                t.output = b""
                t.send("\n")
                t.until(self.PAGING_SUMMARY)
                self.assertNotIn(b"[y/N]", t.output)

            # Filtering is not full disclosure, even after inspecting a file.
            t.output = b""
            t.send("yes\n")
            t.until(self.PAGING_SUMMARY)
            self.assertIn(b"Show all diffs with a first.", t.output)
            self.assertEqual(snapshot(self.root), before)

            t.output = b""
            t.send("a\n")
            self.assertEqual(self.full_patch_payload(t, 132), expected)
            t.output = b""
            t.send("view review-31\n")
            t.until("File number (Enter: back):")
            self.assertEqual(shown_files(t), desired)
            index = int(desired[1].partition(b". ")[0])
            t.output = b""
            t.send(f"{index}\n")
            t.until("File number (Enter: back):")
            self.assertEqual(self.diff_blocks(t.output), [blocks[index - 1]])
            self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("l\n")
            t.until("File number (Enter: back):")
            self.assertEqual(shown_files(t), numbered)
            t.output = b""
            t.send("\n")
            t.until("Write 132 files? [y/N]")
            self.assertEqual(snapshot(self.root), before)
            t.send("yes\n")
            t.until("Applied 132 file change(s).")
            t.exit()
        self.assertEqual((self.root / ".skillstencil/rules.md").read_text(),
                         original + f"- {rule}\n")
        self.command("doctor")

    def test_direct_filter_from_small_write_menu_keeps_plain_view_and_eof(self):
        for command, selected in (("v AGENTS.md", [b"3. AGENTS.md"]),
                                  ("view nonexistent", [])):
            with self.subTest(command=command), Terminal(self.root, size=(12, 32)) as t:
                self.preview(t, "Review the tested platforms.")
                self.assertIn(b"View files: v; find: v TEXT.", t.output)
                t.output = b""
                t.send(command + "\n")
                t.until("File number (Enter: back):")
                self.assertEqual([row for row in t.output.splitlines()
                                  if row.partition(b". ")[0].isdigit()], selected)
                self.assertEqual(snapshot(self.root), {})
                t.output = b""
                t.send("\n")
                t.until("Write 5 files? [y/N]")
                t.output = b""
                # An empty optional query remains ordinary v, not cancellation.
                t.send("VIEW   \n")
                t.until("File number (Enter: back):")
                self.assertIn(b"Read-only file review:", t.output)
                self.assertEqual(len([row for row in t.output.splitlines()
                                      if row.partition(b". ")[0].isdigit()]), 5)
                t.send("\x04")
                t.until("Cancelled. Nothing written.")
                t.exit()
            self.assertEqual(snapshot(self.root), {})

    def test_direct_filter_after_page_return_preserves_frozen_plan(self):
        self.large_plan_fixture(8)
        before = snapshot(self.root)
        rule = "Review the frozen file plan."
        expected = self.capture_full_patch(rule, 20)
        with Terminal(self.root, size=(12, 32)) as t:
            self.start(t, rule)
            t.until(self.PAGING_SUMMARY)
            t.output = b""
            t.send("p\n")
            self.read_page(t)
            t.output = b""
            t.send("r\n")
            t.until(self.PAGING_SUMMARY)
            t.output = b""
            t.send("v review-03\n")
            t.until("File number (Enter: back):")
            selected = [row for row in t.output.splitlines()
                        if row.partition(b". ")[0].isdigit()]
            self.assertEqual(len(selected), 2)
            self.assertEqual(snapshot(self.root), before)
            self.put(".skillstencil/skills/review-03.md", "External editor changed this source.\n")
            changed = snapshot(self.root)
            index = int(selected[0].partition(b". ")[0])
            t.output = b""
            t.send(f"{index}\n")
            t.until("File number (Enter: back):")
            self.assertEqual(self.diff_blocks(t.output), [self.diff_blocks(expected)[index - 1]])
            self.assertNotIn(b"External editor changed this source.", t.output)
            self.assertEqual(snapshot(self.root), changed)
            t.output = b""
            t.send("\n")
            t.until(self.PAGING_SUMMARY)
            t.output = b""
            t.send("a\n")
            self.assertEqual(self.full_patch_payload(t, 20), expected)
            t.send("yes\n")
            t.until("project changed since preview")
            t.exit(2)
        self.assertEqual(snapshot(self.root), changed)

    def test_find_then_back_requires_top_level_write_confirmation(self):
        rule = "List the checked platforms."
        with Terminal(self.root, size=(12, 32)) as t:
            self.preview(t, rule)
            t.send("v\n")
            t.until("File number (Enter: back):")
            t.output = b""
            t.send("f agents.md\n")
            t.until("File number (Enter: back):")
            self.assertIn(b"3. AGENTS.md", t.output)
            self.assertEqual(snapshot(self.root), {})
            t.output = b""
            t.send("3\n")
            t.until("File number (Enter: back):")
            self.assertIn(b"create  AGENTS.md", t.output)
            self.assertEqual(snapshot(self.root), {})
            t.output = b""
            t.send("\n")
            t.until("Write 5 files? [y/N]")
            self.assertEqual(snapshot(self.root), {})
            t.send("yes\n")
            t.until("Applied 5 file change(s).")
            t.exit()
        self.assertIn(rule, (self.root / "AGENTS.md").read_text())
        self.command("doctor")

    def test_read_only_view_can_cancel_or_reenter_the_write_decision(self):
        self.put("AGENTS.md", "My handwritten notes.\r\n")
        before = snapshot(self.root)
        rule = "Name the checked screen."
        for cancel in ("n\n", "No\n", "\x04", None):
            with self.subTest(cancel=cancel), Terminal(self.root) as t:
                self.preview(t, rule)
                t.send("view\n")
                t.until("File number (Enter: back):")
                if cancel is None:
                    t.child.send_signal(signal.SIGINT)
                    t.exit(-signal.SIGINT)
                else:
                    t.send(cancel)
                    t.until("Cancelled. Nothing written.")
                    t.exit()
            self.assertEqual(snapshot(self.root), before)
        with Terminal(self.root) as t:
            self.preview(t, rule)
            t.send("v\n")
            t.until("File number (Enter: back):")
            t.output = b""
            t.send("3\n")
            t.until("File number (Enter: back):")
            self.assertIn(b"update  AGENTS.md", t.output)
            self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("\n")
            t.until("Write 5 files? [y/N]")
            self.assertEqual(snapshot(self.root), before)
            t.send("yes\n")
            t.until("Applied 5 file change(s).")
            t.exit()
        for name in ("AGENTS.md", "CLAUDE.md"):
            self.assertIn(rule, (self.root / name).read_text())
        self.assertTrue((self.root / "AGENTS.md").read_bytes().startswith(before[Path("AGENTS.md")]))

    def test_view_replays_the_original_plan_and_never_accepts_stale_changes(self):
        self.put("AGENTS.md", "Keep these local notes.\n")
        with Terminal(self.root) as t:
            self.preview(t, "List the checked platforms.")
            t.send("v\n")
            t.until("File number (Enter: back):")
            self.put("AGENTS.md", "Another editor's newer notes.\nNew second line.\nNew third line.\n")
            changed = snapshot(self.root)
            t.output = b""
            t.send("3\n")
            t.until("File number (Enter: back):")
            self.assertIn(b"update  AGENTS.md", t.output)
            self.assertIn(b"@@ from line 2 @@", t.output)
            self.assertNotIn(b"@@ from line 4 @@", t.output)
            t.output = b""
            t.send("\n")
            t.until("Write 5 files? [y/N]")
            t.send("y\n")
            t.until("project changed since preview")
            t.exit(2)
        self.assertEqual(snapshot(self.root), changed)

    @staticmethod
    def diff_blocks(output):
        """Actual preview hunks; normalize only sync's extra header space/PTY EOL."""
        blocks = []
        for row in output.splitlines():
            if row.startswith((b"create  ", b"update  ")):
                action, path = row.split(None, 1)
                blocks.append([action + b"  " + path])
            elif blocks and row.startswith((b"  @@ from line ", b"+", b"-", b"  (no final newline)", b"  (line ending: ", b"  (trailing ")):
                blocks[-1].append(row)
        return blocks

    def large_plan_fixture(self, count):
        original = "# Project rules\n- Read the test notes.\n"
        ids = [f"review-{i:02}" for i in range(count)]
        self.put(".skillstencil/rules.md", original)
        self.put(".skillstencil/skills.tsv", "".join(f"{i}\tReview test notes.\n" for i in ids))
        for skill in ids:
            self.put(f".skillstencil/skills/{skill}.md", f"Read notes for {skill}.\n")
        return original

    def test_large_plan_requires_explicit_full_reveal_and_preserves_frozen_diffs(self):
        rule = "List the frozen test results."
        original = self.large_plan_fixture(9)
        before = snapshot(self.root)
        # Ordinary sync in a separate disposable project is an independent
        # oracle for every generated diff, including its order.
        with tempfile.TemporaryDirectory() as tmp:
            shadow = Path(tmp) / "project"
            shutil.copytree(self.root, shadow)
            (shadow / ".skillstencil/rules.md").write_text(original + f"- {rule}\n")
            sync = subprocess.run([BIN, "sync"], cwd=shadow, capture_output=True, check=True, timeout=10)
        expected = [[b"update  .skillstencil/rules.md", b"  @@ from line 3 @@", f"+- {rule}".encode()]]
        expected.extend(self.diff_blocks(sync.stdout))
        self.assertEqual(len(expected), 22)
        self.assertEqual(len({b[0] for b in expected}), 22)
        self.assertEqual(snapshot(self.root), before)
        summary = "Review first [a/p/v/m/e/N]:"
        with Terminal(self.root, size=(12, 32)) as t:
            self.start(t, rule)
            t.until(summary)
            self.assertIn(b"Large preview: summary only.", t.output)
            self.assertIn(b"Preview: 22 file change(s). Nothing written.", t.output)
            self.assertIn(b"Create: 21  Update: 1", t.output)
            menu = [row.rstrip() for row in t.output.splitlines()[-7:]]
            self.assertTrue(all(len(row) <= 32 for row in menu), menu)
            self.assertEqual(menu[-1], b"Review first [a/p/v/m/e/N]:")
            self.assertEqual(self.diff_blocks(t.output), [])
            self.assertNotIn(b"[y/N]", t.output)
            for early in ("y", "YeS"):
                t.output = b""
                t.send(early + "\n")
                t.until(summary)
                self.assertIn(b"Show all diffs with a first.", t.output)
                self.assertEqual(self.diff_blocks(t.output), [])
                self.assertNotIn(b"[y/N]", t.output)
                self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("v\n")
            t.until("File number (Enter: back):")
            numbered = [row for row in t.output.splitlines() if row.partition(b". ")[0].isdigit()]
            self.assertEqual(numbered, [f"{i}. ".encode() + block[0].split(b"  ", 1)[1]
                                        for i, block in enumerate(expected, 1)])
            desired = [row for row in numbered if b"/review-03/" in row]
            self.assertEqual(len(desired), 2)
            t.output = b""
            t.send("f ReViEw-03\n")
            t.until("File number (Enter: back):")
            self.assertEqual([r for r in t.output.splitlines() if r.partition(b". ")[0].isdigit()], desired)
            for entry in ("y", "a", "999"):
                t.output = b""
                t.send(entry + "\n")
                t.until("File number (Enter: back):")
                self.assertIn(b"Choose a listed file number.", t.output)
                self.assertNotIn(b"[y/N]", t.output)
                self.assertEqual(snapshot(self.root), before)
            for row in desired:
                number = int(row.partition(b". ")[0])
                t.output = b""
                t.send(f"{number}\n")
                t.until("File number (Enter: back):")
                self.assertEqual(self.diff_blocks(t.output), [expected[number - 1]])
                self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("\n")
            t.until(summary)
            self.assertNotIn(b"[y/N]", t.output)
            t.output = b""
            t.send("yes\n")
            t.until(summary)
            self.assertIn(b"Show all diffs with a first.", t.output)
            self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("ALL\n")
            t.until("Write 22 files? [y/N]")
            self.assertIn(b"Full preview: 22 file change(s). Nothing written.", t.output)
            self.assertEqual(self.diff_blocks(t.output), expected)
            self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("v\n")
            t.until("File number (Enter: back):")
            t.output = b""
            t.send("\n")
            t.until("Write 22 files? [y/N]")
            self.assertEqual(snapshot(self.root), before)
            t.send("yes\n")
            t.until("Applied 22 file change(s).")
            t.exit()
        self.assertEqual((self.root / ".skillstencil/rules.md").read_text(), original + f"- {rule}\n")
        self.command("doctor")

    def test_large_plan_edit_resets_reveal_and_stale_plan_never_writes(self):
        self.large_plan_fixture(8)
        before = snapshot(self.root)
        summary = "Review first [a/p/v/m/e/N]:"
        prompt = "Replacement rule (one line; Enter to cancel):"
        with Terminal(self.root, size=(24, 80)) as t:
            self.start(t, "First draft to discard.")
            t.until(summary)
            t.output = b""
            t.send("e\n")
            t.until(prompt)
            t.output = b""
            t.send("Second draft to discard.\n")
            t.until(summary)
            self.assertEqual(self.diff_blocks(t.output), [])
            t.output = b""
            t.send("a\n")
            t.until("[y/N]")
            self.assertNotIn(b"First draft to discard.", t.output)
            self.assertIn(b"+- Second draft to discard.", t.output)
            self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("edit\n")
            t.until(prompt)
            t.output = b""
            t.send("Third draft, not yet saved.\n")
            t.until(summary)
            self.assertNotIn(b"[y/N]", t.output)
            self.assertEqual(self.diff_blocks(t.output), [])
            self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("yes\n")
            t.until(summary)
            self.assertIn(b"Show all diffs with a first.", t.output)
            self.assertEqual(snapshot(self.root), before)
            # A concurrent edit cannot change the displayed frozen plan or
            # be accidentally committed when the old plan is confirmed.
            self.put(".skillstencil/skills/review-03.md", "Another editor changed this body.\n")
            changed = snapshot(self.root)
            t.output = b""
            t.send("a\n")
            t.until("[y/N]")
            self.assertIn(b"+Read notes for review-03.", t.output)
            self.assertNotIn(b"Another editor changed this body.", t.output)
            self.assertIn(b"+- Third draft, not yet saved.", t.output)
            self.assertNotIn(b"Second draft to discard.", t.output)
            self.assertEqual(snapshot(self.root), changed)
            t.send("y\n")
            t.until("project changed since preview")
            t.exit(2)
        self.assertEqual(snapshot(self.root), changed)

    def test_large_plan_path_threshold_is_strictly_above_sixteen(self):
        for count in (16, 17):
            with self.subTest(changes=count), tempfile.TemporaryDirectory() as tmp:
                self.root = Path(tmp).resolve()
                self.large_plan_fixture(7)
                self.command("sync", "--apply")
                generated = sorted(self.root.glob(".agents/skills/*/SKILL.md"))
                generated.extend(sorted(self.root.glob(".claude/skills/*/SKILL.md")))
                self.assertEqual(len(generated), 14)
                # Three rules copies change; missing generated copies make
                # exactly the remainder. Inventory is stable.
                for path in generated[:count - 3]:
                    path.unlink()
                before = snapshot(self.root)
                with Terminal(self.root, size=(12, 32)) as t:
                    self.start(t, "List the checked platforms.")
                    t.until(f"Preview: {count} file change(s).")
                    if count == 16:
                        t.until("Write 16 files? [y/N]")
                        self.assertEqual(len(self.diff_blocks(t.output)), 16)
                        self.assertNotIn(b"summary only", t.output)
                    else:
                        t.until("Review first [a/p/v/m/e/N]:")
                        self.assertEqual(self.diff_blocks(t.output), [])
                        self.assertNotIn(b"[y/N]", t.output)
                    self.assertEqual(snapshot(self.root), before)
                    t.send("\n")
                    t.until("Cancelled. Nothing written.")
                    t.exit()
                self.assertEqual(snapshot(self.root), before)

    def test_large_plan_utf8_diff_byte_threshold_is_strictly_above_16_kib(self):
        path = ".claude/skills/review-00/SKILL.md"
        def create_block(data):
            return [f"create  {path}".encode(), b"  @@ from line 1 @@",
                    *[b"+" + row for row in data.splitlines()]]
        def byte_count(block):
            return len(b"\n".join(block) + b"\n")
        for total in (16 * 1024, 16 * 1024 + 1):
            with self.subTest(diff_bytes=total), tempfile.TemporaryDirectory() as tmp:
                self.root = Path(tmp).resolve()
                self.large_plan_fixture(1)
                self.command("sync", "--apply")
                target = self.root / path
                padding = total - byte_count(create_block(target.read_bytes()))
                self.assertGreater(padding, 0)
                # Hangul takes three UTF-8 bytes. Count rendered bytes, not
                # characters or the size of a generated file.
                body = "Read notes for review-00." + "가" * (padding // 3) + "x" * (padding % 3) + "\n"
                self.put(".skillstencil/skills/review-00.md", body)
                self.command("sync", "--apply")
                expected = create_block(target.read_bytes())
                self.assertEqual(byte_count(expected), total)
                target.unlink()
                before = snapshot(self.root)
                with Terminal(self.root, size=(24, 80)) as t:
                    self.start(t, "")
                    t.until("Preview: 1 file change(s).")
                    if total == 16 * 1024:
                        t.until("Write 1 file? [y/N]")
                        self.assertNotIn(b"summary only", t.output)
                    else:
                        t.until("Review first [a/p/v/m/e/N]:")
                        self.assertEqual(self.diff_blocks(t.output), [])
                        self.assertNotIn(b"[y/N]", t.output)
                        t.output = b""
                        t.send("a\n")
                        t.until("Write 1 file? [y/N]")
                    self.assertEqual(self.diff_blocks(t.output), [expected])
                    self.assertEqual(snapshot(self.root), before)
                    t.send("\n")
                    t.until("Cancelled. Nothing written.")
                    t.exit()
                self.assertEqual(snapshot(self.root), before)

    def test_large_unchanged_content_keeps_a_small_real_diff_inline(self):
        self.put(".skillstencil/rules.md", "# Project rules\n- Existing rule.\n")
        self.put(".skillstencil/skills.tsv", "# Empty catalog.\n")
        for name in ("AGENTS.md", "CLAUDE.md"):
            self.put(name, "# Handwritten notes\n" + "unchanged " * 2300 + "body.\n")
        self.command("sync", "--apply")
        before = snapshot(self.root)
        with Terminal(self.root, size=(12, 32)) as t:
            self.preview(t, "List the checked platforms.")
            self.assertNotIn(b"summary only", t.output)
            self.assertEqual(len(self.diff_blocks(t.output)), 3)
            self.assertNotIn(b"unchanged unchanged", t.output)
            self.assertEqual(snapshot(self.root), before)
            t.send("\n")
            t.until("Cancelled. Nothing written.")
            t.exit()
        self.assertEqual(snapshot(self.root), before)

    PAGE_HEADER = re.compile(rb"(?m)^Page (\d+)/(\d+) \((\d+) bytes(, continued from previous page)?(, continues on next page)?\):\n")
    PAGE_MENU = "q: cancel]:"
    PAGING_SUMMARY = "Review first [a/p/v/m/e/N]:"

    def full_patch_payload(self, t, count):
        """Capture exact old-style show_change bytes; remove only PTY ONLCR."""
        files = "file" if count == 1 else "files"
        t.until(f"Write {count} {files}? [y/N]", timeout=15)
        output = t.output.replace(b"\r\n", b"\n")
        opening = f"Full preview: {count} file change(s). Nothing written.\n".encode()
        start = output.index(opening) + len(opening)
        end = output.index(b"\nView files: v; find: v TEXT.", start)
        return output[start:end]

    def capture_full_patch(self, rule, count):
        before = snapshot(self.root)
        with Terminal(self.root, size=(24, 80)) as t:
            self.start(t, rule)
            t.until(self.PAGING_SUMMARY)
            t.output = b""
            t.send("a\n")
            payload = self.full_patch_payload(t, count)
            self.assertEqual(snapshot(self.root), before)
            t.send("\n")
            t.until("Cancelled. Nothing written.")
            t.exit()
        self.assertEqual(snapshot(self.root), before)
        return payload

    def long_page_failure(self, t, h, index, count, length, previous, following,
                          payload, framing, output):
        # Only called after the target's unchanged strict framing assertion
        # fails. No additional PTY reads and no replacement comparison.
        raw = t.output
        trace = t.long_page_trace
        final = LongPageTrace.flags(t.master)
        boundary = h.end() + length
        mismatch = LongPageTrace.difference(output[boundary:boundary + len(framing)], framing)
        mismatch_offset = boundary + mismatch["first"] if not mismatch["exact"] else None
        raw_boundary = LongPageTrace.raw_index(raw, boundary)
        raw_mismatch = (LongPageTrace.raw_index(raw, mismatch_offset)
                        if mismatch_offset is not None else None)
        meta = {"index": index, "count": count, "declared_length": length,
                "previous": previous, "following": following,
                "header_start": h.start(), "header_end": h.end(),
                "header_hex": output[h.start():min(h.end(), h.start() + 192)].hex(),
                "payload": LongPageTrace.digest(payload),
                "payload_ends_lf": payload.endswith(b"\n"),
                "payload_tail_hex": payload[-64:].hex(),
                "normalized": LongPageTrace.digest(output),
                "raw": LongPageTrace.digest(raw),
                "normalized_payload_end": boundary, "raw_payload_end": raw_boundary,
                "expected_framing_hex": framing.hex(),
                "actual_post_payload_hex": output[boundary:boundary + 160].hex(),
                "framing_comparison": mismatch,
                "normalized_mismatch": mismatch_offset, "raw_mismatch": raw_mismatch,
                "final_termios": final, "raw_cap": LongPageTrace.RAW_CAP,
                "raw_complete": len(raw) <= LongPageTrace.RAW_CAP}
        if raw_boundary is not None:
            meta["raw_boundary_window_hex"] = raw[max(0, raw_boundary - 64):raw_boundary + 64].hex()
        if raw_mismatch is not None:
            meta["raw_mismatch_window_hex"] = raw[max(0, raw_mismatch - 64):raw_mismatch + 64].hex()
        if trace is not None:
            bits = trace.bitmap()
            meta.update(initial_termios=trace.initial, trace_start=trace.start,
                        read_count=trace.count, read_bytes=trace.length,
                        exact_read_map=trace.start + trace.length == len(raw) and trace.length <= trace.RAW_CAP,
                        read_map=LongPageTrace.digest(bits),
                        read_map_encoding="bit N marks cumulative os.read end; little-endian bits; bit0 initial",
                        raw_boundary_read_ends=trace.neighbors(raw_boundary, len(raw)),
                        raw_mismatch_read_ends=trace.neighbors(raw_mismatch, len(raw)))
        else:
            bits = None
            meta["trace_missing"] = True
        if not meta["raw_complete"]:
            meta.update(raw_head_hex=raw[:96].hex(), raw_tail_hex=raw[-96:].hex())
        print("PTY_LONG_FAILURE " + json.dumps(meta, sort_keys=True), flush=True)
        if bits is not None:
            LongPageTrace.chunks("read-map", bits)
        if meta["raw_complete"]:
            LongPageTrace.chunks("raw-page", raw)
        # The raw failure must be emitted before attempting a separate
        # ordinary read-only CLI pipe oracle on an identical shadow fixture.
        try:
            self.long_page_pipe_oracle(t, h, index, count, length, previous, following,
                                       payload, output, final)
        except Exception as error:
            print("PTY_LONG_ORACLE_ERROR " + type(error).__name__, flush=True)

    def long_page_pipe_oracle(self, t, h, index, count, length, previous, following,
                              payload, output, final):
        with tempfile.TemporaryDirectory() as temp:
            shadow = Path(temp) / "shadow"
            shutil.copytree(self.root, shadow)
            before = snapshot(shadow)
            data = LongPageTrace.sync_pipe(shadow)
            if snapshot(shadow) != before:
                raise ValueError("ordinary sync altered shadow fixture")
        body = LongPageTrace.pipe_body(data)
        pages = LongPageTrace.partition(body)
        report = {"full_expected_vs_pipe": LongPageTrace.difference(t.long_page_expected, body),
                  "pipe_preview": LongPageTrace.digest(data), "declared_index": index,
                  "declared_count": count, "pipe_page_count": len(pages)}
        if 1 <= index <= len(pages):
            header, wanted, separator, prior, after = LongPageTrace.frame(pages, index)
            logical = header + wanted + separator
            # Compare only through the original marker, not input echo or
            # an optional trailing space read after that marker.
            marker_end = output.index(self.PAGE_MENU.encode(), h.end()) + len(self.PAGE_MENU.encode())
            actual = output[h.start():marker_end]
            report.update(expected_page_length=len(wanted), expected_previous=prior,
                          expected_following=after,
                          declared_matches=(count == len(pages) and length == len(wanted)
                                            and previous == prior and following == after),
                          actual_payload_vs_pipe=LongPageTrace.difference(payload, wanted),
                          actual_logical_frame_vs_pipe=LongPageTrace.difference(actual, logical))
            trace = t.long_page_trace
            if trace is not None:
                raw_start = LongPageTrace.raw_index(t.output, h.start())
                raw_end = LongPageTrace.raw_index(t.output, marker_end)
                expected_raw = trace.transport(logical, final)
                if raw_start is not None and raw_end is not None and expected_raw is not None:
                    raw_diff = LongPageTrace.difference(t.output[raw_start:raw_end], expected_raw)
                    if not raw_diff["exact"]:
                        offset = raw_start + raw_diff["first"]
                        raw_diff.update(raw_offset=offset,
                                        read_ends=trace.neighbors(offset, len(t.output)))
                    report["actual_raw_frame_vs_transport_oracle"] = raw_diff
        print("PTY_LONG_PIPE_ORACLE " + json.dumps(report, sort_keys=True), flush=True)

    def read_page(self, t, *, file=False):
        t.until(self.PAGE_MENU)
        output = t.output.replace(b"\r\n", b"\n")
        headers = list(self.PAGE_HEADER.finditer(output))
        self.assertEqual(len(headers), 1, output[:500])
        h = headers[0]
        index, count, length = map(int, h.groups()[:3])
        previous, following = bool(h.group(4)), bool(h.group(5))
        self.assertTrue(1 <= index <= count)
        self.assertTrue(1 <= length <= 2048)
        payload = output[h.end():h.end() + length]
        self.assertEqual(len(payload), length)
        payload.decode("utf-8", errors="strict")
        self.assertLessEqual(payload.count(b"\n") + (not payload.endswith(b"\n")), 12)
        self.assertEqual(following, index < count and not payload.endswith(b"\n"))
        if index == 1:
            self.assertFalse(previous)
        verb = b"finish" if index == count else b"next"
        if file:
            menu = b"\nFile page [Enter: " + verb + b", b: back, g N: seen, a: whole file, r: file list, q: cancel]:"
        else:
            menu = b"\nPage review [Enter: " + verb + b", b: back, g N: seen, a: all, r: review menu, e: edit, q: cancel]:"
        framing = (b"" if payload.endswith(b"\n") else b"\n") + menu
        try:
            self.assertTrue(output[h.end() + length:].startswith(framing), output[-300:])
        except AssertionError:
            if t.long_page_expected is not None:
                try:
                    self.long_page_failure(t, h, index, count, length, previous, following,
                                           payload, framing, output)
                except Exception:
                    # A diagnostic failure (including its sink) must not
                    # replace the original strict assertion.
                    pass
            raise
        self.assertNotIn(b"[y/N]", output)
        return index, count, payload, previous, following

    def next_page(self, t, current, *, file=False):
        t.output = b""
        if t.long_page_expected is not None:
            t.start_long_page_trace()
        t.send("\n")
        new = self.read_page(t, file=file)
        self.assertEqual(new[:2], (current[0] + 1, current[1]))
        self.assertEqual(new[3], current[4])
        return new

    def collect_remaining_pages(self, t, pages, before, *, file=False):
        while pages[-1][0] < pages[-1][1]:
            pages.append(self.next_page(t, pages[-1], file=file))
            self.assertEqual(snapshot(self.root), before)
        self.assertEqual(len(pages), pages[-1][1])
        return b"".join(page[2] for page in pages)

    def finish_paging(self, t, count, before):
        # Last-page bytes have been emitted already; Enter only switches to
        # the old write decision, and must never replay the full patch.
        files = "file" if count == 1 else "files"
        t.output = b""
        t.send("\n")
        t.until(f"Write {count} {files}? [y/N]")
        self.assertNotIn(b"Full preview:", t.output)
        self.assertIsNone(self.PAGE_HEADER.search(t.output.replace(b"\r\n", b"\n")))
        self.assertEqual(self.diff_blocks(t.output), [])
        self.assertEqual(snapshot(self.root), before)

    def assert_page_prompt_only(self, t, entry, before, message=None):
        t.output = b""
        t.send(entry + "\n")
        t.until(self.PAGE_MENU)
        output = t.output.replace(b"\r\n", b"\n")
        self.assertIsNone(self.PAGE_HEADER.search(output), output[:500])
        self.assertNotIn(b"[y/N]", output)
        self.assertEqual(self.diff_blocks(output), [])
        if message:
            self.assertIn(message.encode(), output)
        self.assertEqual(snapshot(self.root), before)

    def file_review_payload(self, t, path):
        t.until("File number (Enter: back):")
        output = t.output.replace(b"\r\n", b"\n")
        starts = list(re.finditer(rb"(?m)^(?:create|update)  " + re.escape(path) + rb"\n", output))
        self.assertEqual(len(starts), 1)
        end = output.index(b"p N: pages; f TEXT:", starts[0].end())
        return output[starts[0].start():end]

    def test_file_paging_exact_utf8_frozen_patch_preserves_summary_consent(self):
        self.large_plan_fixture(8)
        body = ".skillstencil/skills/review-00.md"
        self.put(body, "가🙂" * 1000 + "\nRun tests.  \nRecord results.\t\n")
        self.command("sync", "--apply")
        new_body = "나🙃" * 1000 + "\nRun tests.\nRecord results.\n"
        self.put(body, new_body)
        inventory = self.root / ".skillstencil/generated.tsv"
        inventory.write_bytes(inventory.read_bytes().replace(b"review-07\n", b"review-07\r\n"))
        before = snapshot(self.root)
        all_patch = self.capture_full_patch("", 3)
        full_blocks = self.diff_blocks(all_patch)
        self.assertEqual(len(full_blocks), 3)
        self.assertIn(b"  (line ending: CRLF)\n", all_patch)
        with tempfile.TemporaryDirectory() as tmp:
            shadow = Path(tmp) / "project"
            shutil.copytree(self.root, shadow)
            subprocess.run([BIN, "sync", "--apply"], cwd=shadow, capture_output=True, check=True)
            expected_tree = snapshot(shadow)
        with Terminal(self.root, size=(12, 32)) as t:
            self.start(t, "")
            t.until(self.PAGING_SUMMARY)
            t.output = b""
            t.send("v .agents\\skills\\review-00\n")
            t.until("File number (Enter: back):")
            self.assertIn(b"p N: pages", t.output)
            wanted = [row for row in t.output.splitlines() if b"/review-00/SKILL.md" in row]
            self.assertEqual(len(wanted), 1)
            index, path = wanted[0].split(b". ", 1)
            number = int(index)
            t.output = b""
            t.send(f"{number}\n")
            expected = self.file_review_payload(t, path)
            self.assertEqual(self.diff_blocks(expected), [full_blocks[number - 1]])
            self.assertIn("가🙂".encode(), expected)
            self.assertIn("나🙃".encode(), expected)
            self.assertIn(b"  (trailing spaces: 2)\n", expected)
            self.assertIn(b"  (trailing tabs: 1)\n", expected)
            for invalid in ("p", "page 0", "p -1", "p +1", "p 4", "p １", "p 1 extra",
                            "p 999999999999999999999999999"):
                with self.subTest(invalid=invalid):
                    t.output = b""
                    t.send(invalid + "\n")
                    t.until("File number (Enter: back):")
                    self.assertIn(b"Choose a listed file number with p N.", t.output)
                    self.assertIsNone(self.PAGE_HEADER.search(t.output.replace(b"\r\n", b"\n")))
                    self.assertNotIn(b"[y/N]", t.output)
                    self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send(f"PaGe 00{number}\n")
            first = self.read_page(t, file=True)
            self.assertGreater(first[1], 3)
            for choice, message in (("b", "Already at the first page."),
                                    ("g 2", "Choose a seen page with g 1 through g 1."),
                                    ("yes", "File review is read-only."),
                                    ("e", "Use Enter, b, g N, a, r or q.")):
                self.assert_page_prompt_only(t, choice, before, message)
            second = self.next_page(t, first, file=True)
            t.output = b""
            t.send("g 1\n")
            self.assertEqual(self.read_page(t, file=True), first)
            self.assertEqual(self.next_page(t, first, file=True), second)
            pages = [first, second]
            self.assertEqual(self.collect_remaining_pages(t, pages, before, file=True), expected)
            self.assertTrue(any(p[3] and p[4] for p in pages))
            self.assert_page_prompt_only(t, "YES", before, "File review is read-only.")
            t.output = b""
            t.send("\n")
            t.until("File number (Enter: back):")
            self.assertIn(b"Back to file review. Nothing written.", t.output)
            self.assertNotIn(b"[y/N]", t.output)
            self.assertEqual(snapshot(self.root), before)
            # A restart shows the same first page; a from inside review reveals
            # only that exact file, without revealing the rest of the plan.
            t.output = b""
            t.send(f"p {number}\n")
            self.assertEqual(self.read_page(t, file=True), first)
            t.output = b""
            t.send("a\n")
            self.assertEqual(self.file_review_payload(t, path), expected)
            self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send(f"p {number}\n")
            self.assertEqual(self.read_page(t, file=True), first)
            self.next_page(t, first, file=True)
            t.output = b""
            t.send("r\n")
            t.until("File number (Enter: back):")
            self.assertNotIn(b"[y/N]", t.output)
            t.output = b""
            t.send("\n")
            t.until(self.PAGING_SUMMARY)
            self.assertNotIn(b"[y/N]", t.output)
            t.output = b""
            t.send("yes\n")
            t.until(self.PAGING_SUMMARY)
            self.assertIn(b"Show all diffs with a first.", t.output)
            self.assertNotIn(b"[y/N]", t.output)
            self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("a\n")
            self.assertEqual(self.full_patch_payload(t, 3), all_patch)
            self.assertEqual(snapshot(self.root), before)
            t.send("yes\n")
            t.until("Applied 3 file change(s).")
            t.exit()
        self.assertEqual(snapshot(self.root), expected_tree)
        self.command("doctor")

    def test_file_paging_small_write_menu_cancel_eof_and_stale_preview(self):
        self.put("AGENTS.md", "Handwritten notes.\n")
        before = snapshot(self.root)
        rule = "List tests that were run."
        for cancel in ("q\n", "No\n", "\x04", None):
            with self.subTest(cancel=cancel), Terminal(self.root) as t:
                self.preview(t, rule)
                t.output = b""
                t.send("v agents.md\n")
                t.until("File number (Enter: back):")
                t.output = b""
                t.send("p 3\n")
                first = self.read_page(t, file=True)
                self.assertEqual(first[:2], (1, 1))
                self.assertEqual(snapshot(self.root), before)
                self.assert_page_prompt_only(t, "y", before, "File review is read-only.")
                if cancel is None:
                    t.child.send_signal(signal.SIGINT)
                    t.exit(-signal.SIGINT)
                else:
                    t.send(cancel)
                    t.until("Cancelled. Nothing written.")
                    t.exit()
            self.assertEqual(snapshot(self.root), before)
        with Terminal(self.root) as t:
            self.preview(t, rule)
            t.output = b""
            t.send("v agents.md\n")
            t.until("File number (Enter: back):")
            t.output = b""
            t.send("p 3\n")
            original = self.read_page(t, file=True)
            self.put("AGENTS.md", "Another editor's notes.\nNew line.\n")
            changed = snapshot(self.root)
            # Re-entering this read-only file does NOT regenerate its patch.
            t.output = b""
            t.send("\n")
            t.until("File number (Enter: back):")
            self.assertNotIn(b"[y/N]", t.output)
            t.output = b""
            t.send("p 3\n")
            self.assertEqual(self.read_page(t, file=True), original)
            t.output = b""
            t.send("r\n")
            t.until("File number (Enter: back):")
            t.output = b""
            t.send("\n")
            t.until("Write 5 files? [y/N]")
            self.assertEqual(snapshot(self.root), changed)
            t.send("y\n")
            t.until("project changed since preview")
            t.exit(2)
        self.assertEqual(snapshot(self.root), changed)

    def test_file_paging_remains_available_when_global_page_limit_is_hit(self):
        self.large_plan_fixture(64)
        for number in range(64):
            self.put(f".skillstencil/skills/review-{number:02}.md", "x\n" * 1000)
        before = snapshot(self.root)
        with Terminal(self.root, size=(12, 32)) as t:
            self.start(t, "List the test results.")
            t.until(self.PAGING_SUMMARY)
            t.output = b""
            t.send("p\n")
            t.until("Review first [a/v/m/e/N]:", timeout=15)
            self.assertIn(b"Paged preview unavailable", t.output)
            t.output = b""
            t.send("v .agents/skills/review-31/\n")
            t.until("File number (Enter: back):")
            rows = [r for r in t.output.splitlines() if b"review-31/SKILL.md" in r]
            self.assertEqual(len(rows), 1)
            number, path = rows[0].split(b". ", 1)
            t.output = b""
            t.send(number.decode() + "\n")
            expected = self.file_review_payload(t, path)
            self.assertEqual(expected.count(b"+x\n"), 1000)
            t.output = b""
            t.send(f"p {number.decode()}\n")
            first = self.read_page(t, file=True)
            self.assertGreater(first[1], 1)
            self.assertIn(b"create  " + path, first[2])
            self.assertLess(len(first[2]), len(expected))
            self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("a\n")
            self.assertEqual(self.file_review_payload(t, path), expected)
            t.send("n\n")
            t.until("Cancelled. Nothing written.")
            t.exit()
        self.assertEqual(snapshot(self.root), before)

    def test_paging_132_paths_exact_payload_back_finish_and_separate_consent(self):
        rule = "List the paged test results."
        original = self.large_plan_fixture(64).rstrip("\n")
        self.put(".skillstencil/rules.md", original)
        before = snapshot(self.root)
        expected = self.capture_full_patch(rule, 132)
        blocks = self.diff_blocks(expected)
        self.assertEqual(len(blocks), 132)
        self.assertIn(b"  (no final newline)\n", expected)
        # Noninteractive sync supplies an independent ordering/content oracle
        # for the generated portion of the old-style preview.
        with tempfile.TemporaryDirectory() as tmp:
            shadow = Path(tmp) / "project"
            shutil.copytree(self.root, shadow)
            (shadow / ".skillstencil/rules.md").write_text(original + f"\n- {rule}\n")
            sync = subprocess.run([BIN, "sync"], cwd=shadow, capture_output=True, check=True, timeout=10)
        self.assertEqual(blocks[1:], self.diff_blocks(sync.stdout))
        self.assertEqual(snapshot(self.root), before)
        with Terminal(self.root, size=(12, 32)) as t:
            self.start(t, rule)
            t.until(self.PAGING_SUMMARY)
            t.output = b""
            t.send("p\n")
            first = self.read_page(t)
            self.assertGreater(first[1], 2)
            self.assertEqual(first[0], 1)
            self.assert_page_prompt_only(t, "b", before, "Already at the first page.")
            self.assert_page_prompt_only(t, "y", before, "Finish paging with Enter, or show all diffs with a first.")
            self.assert_page_prompt_only(t, "v", before)
            self.assert_page_prompt_only(t, "nonsense", before)
            second = self.next_page(t, first)
            self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("B\n")
            self.assertEqual(self.read_page(t), first)
            self.assertEqual(snapshot(self.root), before)
            self.assertEqual(self.next_page(t, first), second)
            pages = [first, second]
            self.assertEqual(self.collect_remaining_pages(t, pages, before), expected)
            self.assert_page_prompt_only(t, "YES", before, "Finish paging with Enter, or show all diffs with a first.")
            self.finish_paging(t, 132, before)
            # Existing v/f IDs and exact per-file frozen patch remain available
            # after the user has finished pages, without unlocking writes inside v.
            t.output = b""
            t.send("v\n")
            t.until("File number (Enter: back):")
            numbered = [r for r in t.output.splitlines() if r.partition(b". ")[0].isdigit()]
            self.assertEqual(numbered, [f"{i}. ".encode() + block[0].split(b"  ", 1)[1]
                                        for i, block in enumerate(blocks, 1)])
            wanted = [r for r in numbered if b"/review-31/" in r]
            self.assertEqual(len(wanted), 2)
            t.output = b""
            t.send("f REVIEW-31\n")
            t.until("File number (Enter: back):")
            self.assertEqual([r for r in t.output.splitlines() if r.partition(b". ")[0].isdigit()], wanted)
            index = int(wanted[1].partition(b". ")[0])
            t.output = b""
            t.send(f"{index}\n")
            t.until("File number (Enter: back):")
            self.assertEqual(self.diff_blocks(t.output), [blocks[index - 1]])
            self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("\n")
            t.until("Write 132 files? [y/N]")
            self.assertEqual(snapshot(self.root), before)
            t.send("yes\n")
            t.until("Applied 132 file change(s).")
            t.exit()
        self.assertEqual((self.root / ".skillstencil/rules.md").read_text(), original + f"\n- {rule}\n")
        self.command("doctor")

    def test_paging_jump_revisits_only_seen_pages_and_preserves_exact_patch(self):
        self.large_plan_fixture(8)
        self.command("sync", "--apply")
        index = self.root / ".skillstencil/generated.tsv"
        index.write_bytes(index.read_bytes().replace(b"review-07\n", b"review-07\r\n"))
        for number in range(8):
            self.put(f".skillstencil/skills/review-{number:02}.md", "Run tests.  \nRecord results.\t\n")
        before = snapshot(self.root)
        expected = self.capture_full_patch("", 17)
        self.assertIn(b"  (line ending: CRLF)\n", expected)
        self.assertIn(b"  (trailing spaces: 2)\n", expected)
        self.assertIn(b"  (trailing tabs: 1)\n", expected)
        with Terminal(self.root, size=(12, 32)) as t:
            self.start(t, "")
            t.until(self.PAGING_SUMMARY)
            t.output = b""
            t.send("p\n")
            first = self.read_page(t)
            self.assertGreater(first[1], 3)
            for invalid in ("g", "go", "g 0", "g 2", "go 999999999999999999999999",
                            "g -1", "g +1", "g １", "g 1.0", "g 1 extra", "g 1 2"):
                with self.subTest(invalid=invalid):
                    self.assert_page_prompt_only(t, invalid, before, "Choose a seen page with g 1 through g 1.")
            second = self.next_page(t, first)
            third = self.next_page(t, second)
            # Optional aliases/whitespace and leading zeros are treated as
            # decimal page numbers, never as consent or a new future page.
            for choice, wanted in (("  G\t001  ", first), ("go 3", third), ("g 2", second)):
                t.output = b""
                t.send(choice + "\n")
                self.assertEqual(self.read_page(t), wanted)
                self.assertEqual(snapshot(self.root), before)
            self.assert_page_prompt_only(t, "g 4", before, "Choose a seen page with g 1 through g 3.")
            self.assert_page_prompt_only(t, "y", before, "Finish paging with Enter")
            t.output = b""
            t.send("g 3\n")
            self.assertEqual(self.read_page(t), third)
            pages = [first, second, third]
            self.assertEqual(self.collect_remaining_pages(t, pages, before), expected)
            last = pages[-1]
            # Revisiting the first and already-seen last page is not a
            # write answer, even after the complete patch was disclosed.
            for number, wanted in ((1, first), (last[0], last)):
                t.output = b""
                t.send(f"g {number}\n")
                self.assertEqual(self.read_page(t), wanted)
                self.assertEqual(snapshot(self.root), before)
            self.assert_page_prompt_only(t, "YES", before, "Finish paging with Enter")
            self.finish_paging(t, 17, before)
            t.send("yes\n")
            t.until("Applied 17 file change(s).")
            t.exit()
        self.command("doctor")

    def test_paging_jump_return_resets_seen_range_stale_plan_and_cancel(self):
        rule = "Review a frozen draft after returning."
        for stale in (False, True):
            with self.subTest(stale=stale), tempfile.TemporaryDirectory() as tmp:
                self.root = Path(tmp).resolve()
                self.large_plan_fixture(8)
                before = snapshot(self.root)
                expected = self.capture_full_patch(rule, 20)
                with Terminal(self.root, size=(12, 32)) as t:
                    self.start(t, rule)
                    t.until(self.PAGING_SUMMARY)
                    t.output = b""
                    t.send("p\n")
                    first = self.read_page(t)
                    second = self.next_page(t, first)
                    third = self.next_page(t, second)
                    t.output = b""
                    t.send("g 1\n")
                    self.assertEqual(self.read_page(t), first)
                    t.output = b""
                    t.send("r\n")
                    t.until(self.PAGING_SUMMARY)
                    self.assertNotIn(b"[y/N]", t.output)
                    self.assertEqual(snapshot(self.root), before)
                    if stale:
                        self.put(".skillstencil/skills/review-03.md", "Owner changed this source.\n")
                        before = snapshot(self.root)
                    t.output = b""
                    t.send("p\n")
                    self.assertEqual(self.read_page(t), first)
                    self.assert_page_prompt_only(t, "g 3", before, "Choose a seen page with g 1 through g 1.")
                    self.assertEqual(self.next_page(t, first), second)
                    self.assertEqual(self.next_page(t, second), third)
                    for number, wanted in ((1, first), (3, third)):
                        t.output = b""
                        t.send(f"g {number}\n")
                        self.assertEqual(self.read_page(t), wanted)
                        self.assertEqual(snapshot(self.root), before)
                    if stale:
                        self.assertEqual(self.collect_remaining_pages(t, [first, second, third], before), expected)
                        self.finish_paging(t, 20, before)
                        t.send("yes\n")
                        t.until("project changed since preview")
                        t.exit(2)
                    else:
                        t.send("q\n")
                        t.until("Cancelled. Nothing written.")
                        t.exit()
                self.assertEqual(snapshot(self.root), before)

    def test_paging_preserves_mixed_line_ending_annotations(self):
        self.large_plan_fixture(8)
        self.command("sync", "--apply")
        index = self.root / ".skillstencil/generated.tsv"
        normalized = index.read_bytes()
        mixed = normalized.replace(b"review-07\n", b"review-07\r\n")
        self.assertNotEqual(mixed, normalized)
        index.write_bytes(mixed)
        for number in range(8):
            self.put(f".skillstencil/skills/review-{number:02}.md", "Read updated notes.\n")
        before = snapshot(self.root)
        expected = self.capture_full_patch("", 17)
        self.assertIn(b"-review-07\n  (line ending: CRLF)\n"
                      b"+review-07\n  (line ending: LF)\n", expected)
        # The normal and paged review must disclose the same exact bytes.
        with Terminal(self.root, size=(12, 32)) as t:
            self.start(t, "")
            t.until(self.PAGING_SUMMARY)
            t.output = b""
            t.send("p\n")
            pages = [self.read_page(t)]
            self.assertEqual(self.collect_remaining_pages(t, pages, before), expected)
            self.finish_paging(t, 17, before)
            t.send("\n")
            t.until("Cancelled. Nothing written.")
            t.exit()
        self.assertEqual(snapshot(self.root), before)

    def test_paging_preserves_trailing_whitespace_counts(self):
        self.large_plan_fixture(8)
        for number in range(8):
            self.put(f".skillstencil/skills/review-{number:02}.md", "Run tests.  \nRecord results.\n")
        self.command("sync", "--apply")
        for number in range(8):
            self.put(f".skillstencil/skills/review-{number:02}.md", "Run tests.\nRecord results.\n")
        self.put(".skillstencil/rules.md", "- Updated shared rule.\n")
        before = snapshot(self.root)
        expected = self.capture_full_patch("", 18)
        self.assertEqual(expected.count(b"-Run tests.  \n  (trailing spaces: 2)\n"), 16)
        with Terminal(self.root, size=(12, 32)) as t:
            self.start(t, "")
            t.until(self.PAGING_SUMMARY)
            t.output = b""
            t.send("p\n")
            pages = [self.read_page(t)]
            self.assertEqual(self.collect_remaining_pages(t, pages, before), expected)
            self.finish_paging(t, 18, before)
            t.send("\n")
            t.until("Cancelled. Nothing written.")
            t.exit()
        self.assertEqual(snapshot(self.root), before)

    def test_paging_long_utf8_line_crlf_bom_and_full_reveal_from_start(self):
        old_source = "\ufeff- " + "가🙂" * 2000 + "\r\n"
        new_source = "\ufeff- " + "나🙃" * 2000 + "\r\n"
        prefix = "\ufeff# Handwritten 팀 notes\r\n"
        self.put(".skillstencil/rules.md", old_source)
        self.put(".skillstencil/skills.tsv", "# Empty catalog.\r\n")
        for path in ("AGENTS.md", "CLAUDE.md"):
            self.put(path, prefix)
        self.command("sync", "--apply")
        self.put(".skillstencil/rules.md", new_source)
        before = snapshot(self.root)
        expected = self.capture_full_patch("", 2)
        self.assertGreater(max(map(len, expected.splitlines())), 2048)
        self.assertIn("\ufeff- 가🙂".encode(), expected)
        self.assertIn("\ufeff- 나🙃".encode(), expected)
        self.assertNotIn(b"\r", expected)  # The original diff's documented LF output.
        # Explicit a from a middle page restarts the *entire* old full patch.
        with Terminal(self.root, size=(24, 80)) as t:
            self.start(t, "")
            t.until(self.PAGING_SUMMARY)
            t.output = b""
            t.send("pages\n")
            first = self.read_page(t)
            second = self.next_page(t, first)
            self.assertTrue(first[4] or second[4])
            t.output = b""
            t.send("a\n")
            self.assertEqual(self.full_patch_payload(t, 2), expected)
            self.assertEqual(snapshot(self.root), before)
            t.send("n\n")
            t.until("Cancelled. Nothing written.")
            t.exit()
        self.assertEqual(snapshot(self.root), before)
        # Sequential review covers every exact byte, including mid-line
        # fragments. Each individual payload decodes as strict UTF-8.
        with Terminal(self.root, size=(12, 32)) as t:
            self.start(t, "")
            t.until(self.PAGING_SUMMARY)
            t.output = b""
            t.start_long_page_trace(expected)
            t.send("P\n")
            pages = [self.read_page(t)]
            self.assertEqual(self.collect_remaining_pages(t, pages, before), expected)
            t.long_page_trace = None
            t.long_page_expected = None
            self.assertTrue(any(p[3] and p[4] for p in pages[1:-1]))
            self.finish_paging(t, 2, before)
            t.send("y\n")
            t.until("Applied 2 file change(s).")
            t.exit()
        self.assertEqual((self.root / ".skillstencil/rules.md").read_bytes(), new_source.encode())
        for path in ("AGENTS.md", "CLAUDE.md"):
            data = (self.root / path).read_bytes()
            self.assertTrue(data.startswith(prefix.encode()))
            self.assertIn(new_source.encode(), data)
            self.assertNotIn(b"\n", data.replace(b"\r\n", b""))
        self.command("doctor")

    def test_paging_edit_restarts_review_and_cancel_eof_never_write(self):
        self.large_plan_fixture(8)
        before = snapshot(self.root)
        replacement = "Second draft to review."
        expected = self.capture_full_patch(replacement, 20)
        with Terminal(self.root, size=(24, 80)) as t:
            self.start(t, "First draft to discard.")
            t.until(self.PAGING_SUMMARY)
            t.output = b""
            t.send("p\n")
            first = self.read_page(t)
            self.next_page(t, first)
            t.output = b""
            t.send("e\n")
            t.until("Replacement rule (one line; Enter to cancel):")
            self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send(replacement + "\n")
            t.until(self.PAGING_SUMMARY)
            self.assertNotIn(b"[y/N]", t.output)
            self.assertEqual(self.diff_blocks(t.output), [])
            t.output = b""
            t.send("page\n")
            restart = self.read_page(t)
            self.assertEqual(restart[0], 1)
            self.assertEqual(restart[2], expected[:len(restart[2])])
            self.assertNotIn(b"First draft to discard.", restart[2])
            self.assert_page_prompt_only(t, "yes", before, "Finish paging with Enter, or show all diffs with a first.")
            t.send("\x04")
            t.until("Cancelled. Nothing written.")
            t.exit()
        self.assertEqual(snapshot(self.root), before)
        for choice in ("q", "n"):
            with self.subTest(cancel=choice), Terminal(self.root, size=(12, 32)) as t:
                self.start(t, replacement)
                t.until(self.PAGING_SUMMARY)
                t.output = b""
                t.send("p\n")
                self.read_page(t)
                t.send(choice + "\n")
                t.until("Cancelled. Nothing written.")
                t.exit()
            self.assertEqual(snapshot(self.root), before)

    def test_paging_return_to_review_menu_discards_disclosure_not_frozen_plan(self):
        self.large_plan_fixture(8)
        before = snapshot(self.root)
        rule = "Review the draft before returning."
        expected = self.capture_full_patch(rule, 20)
        with Terminal(self.root, size=(12, 32)) as t:
            self.start(t, rule)
            t.until(self.PAGING_SUMMARY)
            t.output = b""
            t.send("p\n")
            first = self.read_page(t)
            self.next_page(t, first)
            t.output = b""
            t.send("r\n")
            t.until(self.PAGING_SUMMARY)
            self.assertIn(b"Paging restarts at page 1. Nothing written.", t.output)
            self.assertNotIn(b"[y/N]", t.output)
            self.assertEqual(self.diff_blocks(t.output), [])
            self.assertEqual(snapshot(self.root), before)

            # Return to the *same* frozen plan, even if another editor changes
            # a destination during review. That plan may not be approved later.
            self.put("CLAUDE.md", "Externally edited while reviewing.\n")
            changed = snapshot(self.root)
            t.output = b""
            t.send("YES\n")
            t.until(self.PAGING_SUMMARY)
            self.assertIn(b"Show all diffs with a first.", t.output)
            self.assertNotIn(b"[y/N]", t.output)
            self.assertEqual(snapshot(self.root), changed)
            t.output = b""
            t.send("p\n")
            self.assertEqual(self.read_page(t), first)
            self.assertEqual(self.collect_remaining_pages(t, [first], changed), expected)

            # Even on the last page, returning is not the Enter action that
            # completes paging. The next confirmation requires full disclosure.
            t.output = b""
            t.send("MeNu\n")
            t.until(self.PAGING_SUMMARY)
            self.assertNotIn(b"[y/N]", t.output)
            self.assertEqual(self.diff_blocks(t.output), [])
            t.output = b""
            t.send("a\n")
            self.assertEqual(self.full_patch_payload(t, 20), expected)
            self.assertEqual(snapshot(self.root), changed)
            t.send("yes\n")
            t.until("project changed since preview")
            t.exit(2)
        self.assertEqual(snapshot(self.root), changed)

    def test_paging_return_to_batch_menu_supports_undo_and_add_before_fresh_review(self):
        original = self.large_plan_fixture(8)
        before = snapshot(self.root)
        first, discarded, second = "Keep this rule.", "Discard this rule.", "Add this rule."
        with Terminal(self.root, size=(12, 32)) as t:
            self.start(t, first)
            self.batch_review(t, 20, large=True)
            self.add_batch_rule(t, discarded, 20, entries=2, large=True)
            t.output = b""
            t.send("p\n")
            self.read_page(t)
            t.output = b""
            t.send("ReViEw\n")
            t.until(self.UNDO_SUMMARY)
            self.assertIn(self.UNDO_MENU, t.output)
            self.assertNotIn(b"[y/N]", t.output)
            self.assertEqual(snapshot(self.root), before)
            self.undo_batch_rule(t, 20, 1, large=True)
            self.add_batch_rule(t, second, 20, entries=2, large=True)
            t.output = b""
            t.send("p\n")
            pages = [self.read_page(t)]
            self.assertEqual(pages[0][0], 1)
            payload = self.collect_remaining_pages(t, pages, before)
            self.assertEqual(payload.splitlines().count(("+- " + first).encode()), 3)
            self.assertEqual(payload.splitlines().count(("+- " + second).encode()), 3)
            self.assertNotIn(discarded.encode(), payload)
            self.finish_paging(t, 20, before)
            self.confirm_batch(t, 20, before)
        self.assertEqual((self.root / ".skillstencil/rules.md").read_text(),
                         original + f"- {first}\n- {second}\n")
        self.assert_batch_rule_lines([first, second])

    def test_paging_frozen_source_and_destination_edits_abort_apply(self):
        for changed_path, changed_text in ((".skillstencil/skills/review-03.md", "Another editor changed the source.\n"),
                                           ("CLAUDE.md", "Another editor changed the destination.\n")):
            with self.subTest(path=changed_path), tempfile.TemporaryDirectory() as tmp:
                self.root = Path(tmp).resolve()
                rule = "Review the frozen patch."
                self.large_plan_fixture(8)
                expected = self.capture_full_patch(rule, 20)
                with Terminal(self.root, size=(24, 80)) as t:
                    self.start(t, rule)
                    t.until(self.PAGING_SUMMARY)
                    t.output = b""
                    t.send("p\n")
                    pages = [self.read_page(t)]
                    self.put(changed_path, changed_text)
                    changed = snapshot(self.root)
                    self.assertEqual(self.collect_remaining_pages(t, pages, changed), expected)
                    self.assertNotIn(changed_text.strip().encode(), expected)
                    self.finish_paging(t, 20, changed)
                    t.send("yes\n")
                    t.until("project changed since preview")
                    t.exit(2)
                self.assertEqual(snapshot(self.root), changed)

    def test_paging_page_limit_falls_back_to_read_only_summary_and_full_patch(self):
        self.large_plan_fixture(64)
        # Each generated copy has over 1000 short logical lines. More than
        # 8192 pages at <=12 lines, but well below the raw-byte capture cap.
        for index in range(64):
            self.put(f".skillstencil/skills/review-{index:02}.md", "x\n" * 1000)
        before = snapshot(self.root)
        with Terminal(self.root, size=(12, 32)) as t:
            self.start(t, "List the test results.")
            t.until(self.PAGING_SUMMARY)
            self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("p\n")
            t.until("Review first [a/v/m/e/N]:", timeout=15)
            self.assertIn(b"Paged preview unavailable within its memory and page limits.", t.output)
            self.assertNotIn(b"Paged diffs: type p, then Enter.", t.output)
            self.assertNotIn(b"[y/N]", t.output)
            self.assertEqual(self.diff_blocks(t.output), [])
            self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("y\n")
            t.until("Review first [a/v/m/e/N]:")
            self.assertIn(b"Show all diffs with a first.", t.output)
            self.assertNotIn(b"[y/N]", t.output)
            self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("a\n")
            full = self.full_patch_payload(t, 132)
            self.assertEqual(len(self.diff_blocks(full)), 132)
            self.assertGreater(full.count(b"+x\n"), 128000 - 1)
            self.assertEqual(snapshot(self.root), before)
            t.send("\n")
            t.until("Cancelled. Nothing written.")
            t.exit()
        self.assertEqual(snapshot(self.root), before)

    def test_paging_does_not_change_small_or_noninteractive_preview(self):
        with Terminal(self.root, size=(12, 32)) as t:
            self.preview(t, "Small ordinary draft.")
            self.assertNotIn(b"Review first", t.output)
            self.assertNotIn(b"Page review", t.output)
            self.assertNotIn(b"type p, then Enter", t.output)
            self.assertEqual(len(self.diff_blocks(t.output)), 5)
            t.send("p\n")
            t.until("Cancelled. Nothing written.")
            t.exit()
        self.assertEqual(snapshot(self.root), {})
        self.large_plan_fixture(64)
        before = snapshot(self.root)
        cli = subprocess.run([BIN, "sync"], cwd=self.root, capture_output=True, check=True, timeout=10)
        self.assertEqual(len(self.diff_blocks(cli.stdout)), 131)
        self.assertNotIn(b"Page review", cli.stdout)
        self.assertNotIn(b"summary only", cli.stdout)
        piped = subprocess.run([BIN], input=b"p\ny\n", cwd=self.root, capture_output=True, check=True, timeout=10)
        self.assertNotIn(b"Rule (one line", piped.stdout)
        self.assertNotIn(b"Page review", piped.stdout)
        self.assertEqual(snapshot(self.root), before)

    BATCH_RULES = ".skillstencil/rules.md"
    BATCH_CATALOG = ".skillstencil/skills.tsv"
    BATCH_ADD = "Additional rule (one line; Enter to keep draft):"
    BATCH_MENU = b"Add rule: type m, then Enter."
    BATCH_LIMIT = "Draft limit reached (64 rules or 16 KiB of input)."
    UNDO_SUMMARY = "Review first [a/p/v/m/u/e/N]:"
    UNDO_MENU = b"Undo last draft: type u, Enter."

    def batch_review(self, t, changes, entries=None, large=False):
        t.until(f"Preview: {changes} file change(s). Nothing written.")
        summary = self.UNDO_SUMMARY if entries is not None and entries > 1 else self.PAGING_SUMMARY
        t.until(summary if large else "[y/N]")
        self.assertIn(self.BATCH_MENU, t.output)
        self.assertEqual(self.UNDO_MENU in t.output, entries is not None and entries > 1)
        if entries is not None and entries > 1:
            self.assertIn(f"Draft entries: {entries}. Repeated/saved rules are not added twice.".encode(), t.output)
        if large:
            self.assertNotIn(b"[y/N]", t.output)
            self.assertEqual(self.diff_blocks(t.output), [])

    def add_batch_rule(self, t, rule, changes, entries=None, large=False, alias="m", message=None):
        t.output = b""
        t.send(alias + "\n")
        t.until(self.BATCH_ADD)
        self.assertNotIn(b"[y/N]", t.output)
        t.output = b""
        t.send(rule + "\n")
        self.batch_review(t, changes, entries, large)
        if message:
            self.assertIn(message.encode(), t.output)

    def confirm_batch(self, t, changes, before):
        self.assertEqual(snapshot(self.root), before)
        t.output = b""
        t.send("yes\n")
        t.until(f"Applied {changes} file change(s).")
        t.exit()
        after = snapshot(self.root)
        changed = [path for path in before.keys() | after.keys()
                   if (isinstance(before.get(path), bytes) or isinstance(after.get(path), bytes))
                   and before.get(path) != after.get(path)]
        self.assertEqual(len(changed), changes)
        self.command("doctor")
        self.assertEqual(snapshot(self.root), after)
        return after

    def assert_batch_rule_lines(self, rules):
        expected = ["- " + rule for rule in rules]
        saved = (self.root / self.BATCH_RULES).read_text().splitlines()
        self.assertEqual(saved[-len(expected):], expected)
        for path in (self.BATCH_RULES, "AGENTS.md", "CLAUDE.md"):
            lines = (self.root / path).read_text().splitlines()
            for rule in expected:
                self.assertEqual(lines.count(rule), 1, (path, rule))

    def test_batch_three_and_five_rules_single_session_and_consent(self):
        for existing in (False, True):
            for count in (3, 5):
                with self.subTest(existing=existing, count=count), tempfile.TemporaryDirectory() as tmp:
                    self.root = Path(tmp).resolve()
                    if existing:
                        self.command("init", "--apply")
                        self.command("sync", "--apply")
                    before = snapshot(self.root)
                    rules = [f"Batch rule {i + 1:02}." for i in range(count)]
                    changes = 3 if existing else 5
                    with Terminal(self.root, size=(12, 32)) as t:
                        self.start(t, rules[0])
                        self.batch_review(t, changes)
                        self.assertEqual(snapshot(self.root), before)
                        for i, rule in enumerate(rules[1:], 2):
                            self.add_batch_rule(t, rule, changes, entries=i)
                            self.assertEqual(snapshot(self.root), before)
                        after = self.confirm_batch(t, changes, before)
                    self.assert_batch_rule_lines(rules)
                    self.command("sync", "--apply")
                    self.assertEqual(snapshot(self.root), after)

    def test_batch_duplicate_existing_order_and_blank_additional_repreview(self):
        original = "# Team\n- Already saved rule.\n"
        self.put(self.BATCH_RULES, original)
        self.put(self.BATCH_CATALOG, "# Empty catalog.\n")
        self.command("sync", "--apply")
        before = snapshot(self.root)
        first, second = "First batch rule.", "Second batch rule."
        with Terminal(self.root, size=(24, 80)) as t:
            self.start(t, first)
            self.batch_review(t, 3)
            for i, rule in enumerate((second, "- " + first, "Already saved rule.", second), 2):
                self.add_batch_rule(t, rule, 3, entries=i, alias="more" if i == 2 else "m")
                self.assertEqual(snapshot(self.root), before)
            blocks = self.diff_blocks(t.output)
            for rule in (first, second):
                self.assertEqual(t.output.splitlines().count(("+- " + rule).encode()), 3)
            self.assertNotIn(b"+- Already saved rule.", t.output)
            self.add_batch_rule(t, "", 3, entries=5, message="Draft unchanged. Nothing written.")
            self.assertEqual(self.diff_blocks(t.output), blocks)
            self.confirm_batch(t, 3, before)
        self.assertEqual((self.root / self.BATCH_RULES).read_text(), original + "- " + first + "\n- " + second + "\n")
        self.assert_batch_rule_lines([first, second])

    def test_batch_command_like_initial_and_additional_inputs_remain_literal(self):
        rules = ["m", "y", "e", "p", "a", "v", "q", "n"]
        before = snapshot(self.root)
        with Terminal(self.root, size=(12, 32)) as t:
            self.start(t, rules[0])
            self.batch_review(t, 5)
            self.assertEqual(snapshot(self.root), before)
            for i, rule in enumerate(rules[1:] + ["m"], 2):
                self.add_batch_rule(t, rule, 5, entries=i)
                self.assertEqual(snapshot(self.root), before)
            self.assertEqual(t.output.splitlines().count(b"+- m"), 3)
            self.assertEqual(t.output.splitlines().count(b"+- y"), 3)
            self.confirm_batch(t, 5, before)
        self.assert_batch_rule_lines(rules)

    def test_batch_edit_discards_entire_draft_and_additional_eof_cancels(self):
        before = snapshot(self.root)
        replacement = "Replacement rule (one line; Enter to cancel):"
        for cancel in (True, False):
            with self.subTest(cancel=cancel), Terminal(self.root, size=(12, 32)) as t:
                self.start(t, "Discard first.")
                self.batch_review(t, 5)
                self.add_batch_rule(t, "Discard second.", 5, entries=2)
                t.output = b""
                t.send("e\n")
                t.until(replacement)
                self.assertIn(b"Draft batch discarded. Nothing written.", t.output)
                t.output = b""
                t.send("Replacement only.\n")
                self.batch_review(t, 5)
                self.assertNotIn(b"Discard first.", t.output)
                self.assertNotIn(b"Discard second.", t.output)
                self.assertEqual(snapshot(self.root), before)
                if cancel:
                    t.output = b""
                    t.send("m\n")
                    t.until(self.BATCH_ADD)
                    t.send("\x04")
                    t.until("Cancelled. Nothing written.")
                    t.exit()
                    self.assertEqual(snapshot(self.root), before)
                else:
                    self.add_batch_rule(t, "Replacement companion.", 5, entries=2)
                    self.confirm_batch(t, 5, before)
        self.assert_batch_rule_lines(["Replacement only.", "Replacement companion."])
        self.assertNotIn("Discard", (self.root / self.BATCH_RULES).read_text())

    def test_batch_blank_and_duplicate_existing_noop_stay_noop(self):
        self.put(self.BATCH_RULES, "# Team\n- Already saved.\n")
        self.put(self.BATCH_CATALOG, "# Empty catalog.\n")
        self.command("sync", "--apply")
        before = snapshot(self.root)
        for rule in ("", "Already saved.", "- Already saved."):
            with self.subTest(rule=rule), Terminal(self.root, size=(12, 32)) as t:
                self.start(t, rule)
                t.until("Already up to date. Nothing written.")
                t.exit()
                self.assertNotIn(self.BATCH_MENU, t.output)
                self.assertNotIn(b"[y/N]", t.output)
            self.assertEqual(snapshot(self.root), before)
        # Blank existing input with real sync drift is reviewable. Adding a
        # rule does not create a fictitious empty draft entry.
        (self.root / "CLAUDE.md").unlink()
        before = snapshot(self.root)
        with Terminal(self.root, size=(24, 80)) as t:
            self.start(t, "")
            self.batch_review(t, 1)
            self.add_batch_rule(t, "New rule after blank starting drift.", 3)
            self.assertNotIn(b"Draft entries: 2.", t.output)
            self.confirm_batch(t, 3, before)
        self.assert_batch_rule_lines(["New rule after blank starting drift."])

    def test_batch_crlf_bom_no_final_lf_preserved_across_multiple_rules(self):
        original = "\ufeff# 팀\r\n- Existing rule."
        prefix = "\ufeff# Local handwritten note\r\n"
        rules = ["First CRLF batch rule.", "Second CRLF batch rule."]
        self.put(self.BATCH_RULES, original)
        self.put(self.BATCH_CATALOG, "# Empty catalog.\r\n")
        for path in ("AGENTS.md", "CLAUDE.md"):
            self.put(path, prefix)
        self.command("sync", "--apply")
        before = snapshot(self.root)
        with Terminal(self.root, size=(24, 80)) as t:
            self.start(t, rules[0])
            self.batch_review(t, 3)
            self.add_batch_rule(t, rules[1], 3, entries=2)
            self.confirm_batch(t, 3, before)
        expected = original + "\r\n" + "".join("- " + rule + "\r\n" for rule in rules)
        self.assertEqual((self.root / self.BATCH_RULES).read_bytes(), expected.encode())
        for path in ("AGENTS.md", "CLAUDE.md"):
            data = (self.root / path).read_bytes()
            self.assertTrue(data.startswith(prefix.encode()))
            self.assertIn(expected.encode(), data)
            self.assertNotIn(b"\n", data.replace(b"\r\n", b""))

    def test_batch_exact_64_entry_cap_and_65th_rejected_without_write(self):
        before = snapshot(self.root)
        rules = [f"Cap rule {i:02}." for i in range(1, 65)]
        with Terminal(self.root, size=(12, 32)) as t:
            self.start(t, rules[0])
            self.batch_review(t, 5)
            for i, rule in enumerate(rules[1:], 2):
                self.add_batch_rule(t, rule, 5, entries=i)
                self.assertEqual(snapshot(self.root), before)
            self.add_batch_rule(t, "Cap rule 65 must not appear.", 5, entries=64, message=self.BATCH_LIMIT)
            self.assertNotIn(b"+- Cap rule 65 must not appear.", t.output)
            self.confirm_batch(t, 5, before)
        self.assert_batch_rule_lines(rules)
        self.assertNotIn("Cap rule 65", (self.root / self.BATCH_RULES).read_text())

    def test_batch_exact_16_kib_raw_input_cap_with_duplicate_utf8_entries(self):
        before = snapshot(self.root)
        # Keep individual UTF-8 input lines short for Unix PTY line-buffer
        # portability. 32 * 512 bytes reaches the byte cap below the 64-entry cap.
        rule = "가" * 170 + "XY"
        self.assertEqual(len(rule.encode()), 512)
        with Terminal(self.root, size=(24, 80)) as t:
            self.start(t, rule)
            self.batch_review(t, 5)
            for i in range(2, 33):
                self.add_batch_rule(t, rule, 5, entries=i)
                self.assertEqual(snapshot(self.root), before)
            self.assertEqual(t.output.splitlines().count(("+- " + rule).encode()), 3)
            self.add_batch_rule(t, "Z", 5, entries=32, message=self.BATCH_LIMIT)
            self.assertNotIn(b"+- Z", t.output)
            self.confirm_batch(t, 5, before)
        self.assert_batch_rule_lines([rule])
        self.assertEqual((self.root / self.BATCH_RULES).read_text(), "# Project rules\n- " + rule + "\n")

    def test_batch_invalid_additional_and_source_cap_keep_previous_draft(self):
        # The raw-input and canonical-source caps are independent. Both an
        # invalid additional item and a too-large source must retain the draft.
        header = "# Team\n- "
        original = header + "x" * (16 * 1024 - 30 - len(header) - 1) + "\n"
        self.assertEqual(len(original.encode()), 16 * 1024 - 30)
        self.put(self.BATCH_RULES, original)
        self.put(self.BATCH_CATALOG, "# Empty catalog.\n")
        self.command("sync", "--apply")
        before = snapshot(self.root)
        first = "Short valid rule."
        with Terminal(self.root, size=(24, 80)) as t:
            self.start(t, first)
            self.batch_review(t, 3)
            blocks = self.diff_blocks(t.output)
            for rule, error in (("@import", "Additional rule not added:"),
                                ("Rule would make canonical file exceed its allowed size.", "exceeds 16 KiB")):
                self.add_batch_rule(t, rule, 3, message="Previous draft retained. Nothing written.")
                self.assertIn(error.encode(), t.output)
                self.assertEqual(self.diff_blocks(t.output), blocks)
                self.assertEqual(snapshot(self.root), before)
            self.confirm_batch(t, 3, before)
        self.assertEqual((self.root / self.BATCH_RULES).read_text(), original + "- " + first + "\n")

    def test_batch_large_summary_view_full_and_pages_reset_on_additional_rule(self):
        original = self.large_plan_fixture(9)
        rules = ["First large draft.", "Second large draft.", "Third large draft.", "Fourth large draft."]
        before = snapshot(self.root)
        with Terminal(self.root, size=(12, 32)) as t:
            self.start(t, rules[0])
            self.batch_review(t, 22, large=True)
            t.output = b""
            t.send("v\n")
            t.until("File number (Enter: back):")
            numbered = [r for r in t.output.splitlines() if r.partition(b". ")[0].isdigit()]
            self.assertEqual(len(numbered), 22)
            t.output = b""
            t.send("f REVIEW-03\n")
            t.until("File number (Enter: back):")
            wanted = [r for r in t.output.splitlines() if r.partition(b". ")[0].isdigit()]
            self.assertEqual(len(wanted), 2)
            t.output = b""
            t.send("m\n")
            t.until("File number (Enter: back):")
            self.assertIn(b"Choose a listed file number.", t.output)
            self.assertNotIn(self.BATCH_ADD.encode(), t.output)
            self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("\n")
            t.until(self.PAGING_SUMMARY)
            self.add_batch_rule(t, rules[1], 22, entries=2, large=True)
            t.output = b""
            t.send("y\n")
            t.until(self.UNDO_SUMMARY)
            self.assertIn(b"Show all diffs with a first.", t.output)
            self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("a\n")
            t.until("Write 22 files? [y/N]")
            self.assertIn(self.BATCH_MENU, t.output)
            for rule in rules[:2]:
                self.assertEqual(t.output.splitlines().count(("+- " + rule).encode()), 3)
            self.assertEqual(snapshot(self.root), before)
            self.add_batch_rule(t, rules[2], 22, entries=3, large=True)
            t.output = b""
            t.send("p\n")
            page = self.read_page(t)
            self.assertEqual(page[0], 1)
            self.assert_page_prompt_only(t, "m", before)
            self.assertNotIn(self.BATCH_ADD.encode(), t.output)
            payload = self.collect_remaining_pages(t, [page], before)
            for rule in rules[:3]:
                self.assertEqual(payload.splitlines().count(("+- " + rule).encode()), 3)
            self.finish_paging(t, 22, before)
            self.add_batch_rule(t, rules[3], 22, entries=4, large=True)
            # Stable viewer IDs on the rebuilt plan, and no implicit review.
            t.output = b""
            t.send("v\n")
            t.until("File number (Enter: back):")
            self.assertEqual([r for r in t.output.splitlines() if r.partition(b". ")[0].isdigit()], numbered)
            t.output = b""
            t.send("f review-03\n")
            t.until("File number (Enter: back):")
            self.assertEqual([r for r in t.output.splitlines() if r.partition(b". ")[0].isdigit()], wanted)
            t.output = b""
            t.send("\n")
            t.until(self.UNDO_SUMMARY)
            self.assertNotIn(b"[y/N]", t.output)
            t.output = b""
            t.send("p\n")
            page = self.read_page(t)
            self.assertEqual(page[0], 1)
            payload = self.collect_remaining_pages(t, [page], before)
            for rule in rules:
                self.assertEqual(payload.splitlines().count(("+- " + rule).encode()), 3)
            self.finish_paging(t, 22, before)
            self.confirm_batch(t, 22, before)
        self.assertEqual((self.root / self.BATCH_RULES).read_text(), original + "".join("- " + rule + "\n" for rule in rules))
        self.assert_batch_rule_lines(rules)

    def test_batch_output_cap_retains_prior_draft_and_requires_fresh_review(self):
        max_bytes = 256 * 1024
        original = "# Project rules\n- Read the test notes.\n"
        first, second = "First near target cap.", "Second would exceed target cap."
        # Measure actual rendered output, not an assumed managed header size.
        with tempfile.TemporaryDirectory() as tmp:
            self.root = Path(tmp).resolve()
            self.put(self.BATCH_RULES, original + "- " + first + "\n")
            self.put(self.BATCH_CATALOG, "# Empty catalog.\n")
            self.command("sync", "--apply")
            overhead = (self.root / "AGENTS.md").stat().st_size
        header = "# Large handwritten notes\n"
        prefix = header + "x" * (max_bytes - 1 - overhead - len(header) - 1) + "\n"
        with tempfile.TemporaryDirectory() as tmp:
            self.root = Path(tmp).resolve()
            self.put(self.BATCH_RULES, original + "- " + first + "\n")
            self.put(self.BATCH_CATALOG, "# Empty catalog.\n")
            self.put("AGENTS.md", prefix)
            self.command("sync", "--apply")
            self.assertEqual((self.root / "AGENTS.md").stat().st_size, max_bytes)
        for confirm in (False, True):
            with self.subTest(confirm=confirm), tempfile.TemporaryDirectory() as tmp:
                self.root = Path(tmp).resolve()
                self.put(self.BATCH_RULES, original)
                self.put(self.BATCH_CATALOG, "# Empty catalog.\n")
                self.put("AGENTS.md", prefix)
                self.command("sync", "--apply")
                self.assertLess((self.root / "AGENTS.md").stat().st_size, max_bytes)
                # Pending skill changes make a summary-only plan. A rejected
                # extra item must invalidate already completed full review.
                self.assertEqual(self.large_plan_fixture(9), original)
                before = snapshot(self.root)
                with Terminal(self.root, size=(12, 32)) as t:
                    self.start(t, first)
                    self.batch_review(t, 22, large=True)
                    t.output = b""
                    t.send("a\n")
                    t.until("Write 22 files? [y/N]")
                    blocks = self.diff_blocks(t.output)
                    self.assertEqual(len(blocks), 22)
                    self.assertEqual(t.output.splitlines().count(("+- " + first).encode()), 3)
                    self.add_batch_rule(t, second, 22, large=True, message="Previous draft retained. Nothing written.")
                    self.assertIn(b"Additional rule not added: AGENTS.md: output exceeds 256 KiB", t.output)
                    self.assertEqual(snapshot(self.root), before)
                    t.output = b""
                    t.send("yes\n")
                    t.until(self.PAGING_SUMMARY)
                    self.assertIn(b"Show all diffs with a first.", t.output)
                    self.assertNotIn(b"[y/N]", t.output)
                    self.assertEqual(self.diff_blocks(t.output), [])
                    self.assertEqual(snapshot(self.root), before)
                    t.output = b""
                    t.send("a\n")
                    t.until("Write 22 files? [y/N]")
                    self.assertEqual(self.diff_blocks(t.output), blocks)
                    self.assertNotIn(("+- " + second).encode(), t.output)
                    if confirm:
                        self.confirm_batch(t, 22, before)
                    else:
                        t.send("\n")
                        t.until("Cancelled. Nothing written.")
                        t.exit()
                        self.assertEqual(snapshot(self.root), before)
                if confirm:
                    self.assertEqual((self.root / "AGENTS.md").stat().st_size, max_bytes)
                    self.assertEqual((self.root / self.BATCH_RULES).read_text(), original + "- " + first + "\n")

    def test_batch_prior_draft_invalidated_by_external_edit_aborts_without_writes(self):
        # Use the established fence conflicts (not any later raw-HTML guard).
        for path, error in (("AGENTS.md", "AGENTS.md: close the handwritten Markdown code fence opened at line 1"),
                            (self.BATCH_RULES, ".skillstencil/rules.md: close the Markdown code fence before adding a rule.")):
            with self.subTest(path=path), tempfile.TemporaryDirectory() as tmp:
                self.root = Path(tmp).resolve()
                self.put(self.BATCH_RULES, "# Team\n- Existing rule.\n")
                self.put(self.BATCH_CATALOG, "# Empty catalog.\n")
                self.command("sync", "--apply")
                before = snapshot(self.root)
                with Terminal(self.root, size=(24, 80)) as t:
                    self.start(t, "First valid draft.")
                    self.batch_review(t, 3)
                    self.assertEqual(snapshot(self.root), before)
                    t.output = b""
                    t.send("m\n")
                    t.until(self.BATCH_ADD)
                    owner_path = self.root / path
                    if path == "AGENTS.md":
                        owner_path.write_bytes(b"```md\nOwner private note.\n" + owner_path.read_bytes())
                    else:
                        self.put(path, "# Team\n```md\nOwner private note.\n")
                    changed = snapshot(self.root)
                    t.output = b""
                    t.send("Another valid draft rule.\n")
                    t.until(error)
                    t.exit(2)
                    self.assertNotIn(b"Previous draft retained.", t.output)
                    self.assertNotIn(b"[y/N]", t.output)
                    self.assertNotIn(b"Preview:", t.output)
                    self.assertNotIn(b"Owner private note.", t.output)
                self.assertEqual(snapshot(self.root), changed)

    def undo_batch_rule(self, t, changes, entries, large=False, alias="u"):
        t.output = b""
        t.send(alias + "\n")
        self.batch_review(t, changes, entries, large)
        self.assertIn(b"Last draft entry discarded. Nothing written.", t.output)

    def test_undo_batch_compact_retype_literal_duplicate_and_minimum(self):
        before = snapshot(self.root)
        with Terminal(self.root, size=(12, 32)) as t:
            self.start(t, "u")  # Rule entry is always literal text.
            self.batch_review(t, 5)
            self.add_batch_rule(t, "undo", 5, entries=2)
            prior = self.diff_blocks(t.output)
            self.add_batch_rule(t, "Wrong last rule.", 5, entries=3)
            self.undo_batch_rule(t, 5, 2, alias="UnDo")
            self.assertEqual(self.diff_blocks(t.output), prior)
            self.assertEqual(snapshot(self.root), before)
            # A duplicate is still an accepted raw input. Undo removes it,
            # not the original rule; rejected/blank additions are not entries.
            self.add_batch_rule(t, "- u", 5, entries=3)
            self.add_batch_rule(t, "", 5, entries=3, message="Draft unchanged.")
            self.add_batch_rule(t, "@import", 5, entries=3, message="Previous draft retained.")
            self.undo_batch_rule(t, 5, 2)
            self.assertEqual(self.diff_blocks(t.output), prior)
            self.undo_batch_rule(t, 5, 1)
            self.assertEqual(t.output.splitlines().count(b"+- u"), 3)
            self.assertNotIn(b"+- undo", t.output)
            self.assertEqual(snapshot(self.root), before)
            self.add_batch_rule(t, "undo", 5, entries=2)
            self.assertEqual(self.diff_blocks(t.output), prior)
            self.add_batch_rule(t, "Corrected last rule.", 5, entries=3)
            self.assertNotIn(b"+- Wrong last rule.", t.output)
            self.confirm_batch(t, 5, before)
        self.assert_batch_rule_lines(["u", "undo", "Corrected last rule."])
        after = snapshot(self.root)
        with Terminal(self.root, size=(24, 80)) as t:
            self.start(t, "Fresh single entry.")
            self.batch_review(t, 3)
            t.send("u\n")
            t.until("Cancelled. Nothing written.")
            t.exit()
        self.assertEqual(snapshot(self.root), after)

    def test_undo_batch_frees_entry_and_utf8_byte_limits(self):
        for count, rule in ((64, "A repeated rule."), (32, "한" * 170 + "XY")):
            with self.subTest(count=count), tempfile.TemporaryDirectory() as tmp:
                self.root = Path(tmp).resolve()
                if count == 32:
                    self.assertEqual(len(rule.encode()), 512)
                before = snapshot(self.root)
                with Terminal(self.root, size=(24, 80)) as t:
                    self.start(t, rule)
                    self.batch_review(t, 5)
                    for i in range(2, count + 1):
                        self.add_batch_rule(t, rule, 5, entries=i)
                    self.add_batch_rule(t, "Rejected at limit.", 5, entries=count, message=self.BATCH_LIMIT)
                    self.undo_batch_rule(t, 5, count - 1)
                    self.assertEqual(snapshot(self.root), before)
                    self.add_batch_rule(t, "Accepted after undo.", 5, entries=count)
                    self.assertNotIn(self.BATCH_LIMIT.encode(), t.output)
                    self.assertNotIn(b"+- Rejected at limit.", t.output)
                    self.confirm_batch(t, 5, before)
                self.assert_batch_rule_lines([rule, "Accepted after undo."])

    def test_undo_batch_large_review_does_not_reuse_full_or_paged_disclosure(self):
        original = self.large_plan_fixture(9)
        before = snapshot(self.root)
        with Terminal(self.root, size=(12, 32)) as t:
            self.start(t, "First rule.")
            self.batch_review(t, 22, large=True)
            self.add_batch_rule(t, "둘째 규칙.", 22, entries=2, large=True)
            t.output = b""
            t.send("a\n")
            reference = self.diff_blocks(self.full_patch_payload(t, 22))
            self.add_batch_rule(t, "Remove last.", 22, entries=3, large=True)
            t.output = b""
            t.send("v\n")
            t.until("File number (Enter: back):")
            t.output = b""
            t.send("undo\n")
            t.until("File number (Enter: back):")
            self.assertIn(b"Choose a listed file number.", t.output)
            self.assertNotIn(b"Last draft entry discarded.", t.output)
            t.output = b""
            t.send("\n")
            t.until(self.UNDO_SUMMARY)
            t.output = b""
            t.send("p\n")
            page = self.read_page(t)
            self.assert_page_prompt_only(t, "u", before, "Use Enter, b, g N, a, r, e or q.")
            payload = self.collect_remaining_pages(t, [page], before)
            self.assertEqual(payload.splitlines().count(b"+- Remove last."), 3)
            self.finish_paging(t, 22, before)
            self.assertIn(self.UNDO_MENU, t.output)

            # A completed page review does not authorize a new plan after u.
            self.undo_batch_rule(t, 22, 2, large=True)
            t.output = b""
            t.send("yes\n")
            t.until(self.UNDO_SUMMARY)
            self.assertIn(b"Show all diffs with a first.", t.output)
            self.assertNotIn(b"[y/N]", t.output)
            self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("p\n")
            page = self.read_page(t)
            payload = self.collect_remaining_pages(t, [page], before)
            self.assertEqual(self.diff_blocks(payload), reference)
            self.finish_paging(t, 22, before)
            self.undo_batch_rule(t, 22, 1, large=True)
            t.output = b""
            t.send("y\n")
            t.until(self.PAGING_SUMMARY)
            self.assertNotIn(self.UNDO_MENU, t.output)
            self.assertEqual(snapshot(self.root), before)
            t.output = b""
            t.send("a\n")
            payload = self.full_patch_payload(t, 22)
            self.assertEqual(payload.splitlines().count(b"+- First rule."), 3)
            self.assertNotIn("+- 둘째 규칙.".encode(), payload)
            self.assertNotIn(b"+- Remove last.", payload)
            self.confirm_batch(t, 22, before)
        self.assertEqual((self.root / self.BATCH_RULES).read_text(), original + "- First rule.\n")

    def test_undo_batch_paging_limit_fallback_preserves_conditional_menu(self):
        self.large_plan_fixture(64)
        for index in range(64):
            self.put(f".skillstencil/skills/review-{index:02}.md", "x\n" * 1000)
        before = snapshot(self.root)
        with Terminal(self.root, size=(12, 32)) as t:
            self.start(t, "Keep first.")
            self.batch_review(t, 132, large=True)
            self.add_batch_rule(t, "Remove last.", 132, entries=2, large=True)
            for count, prompt in ((2, "Review first [a/v/m/u/e/N]:"),
                                  (1, "Review first [a/v/m/e/N]:")):
                t.output = b""
                t.send("p\n")
                t.until(prompt, timeout=15)
                self.assertIn(b"Paged preview unavailable within its memory and page limits.", t.output)
                self.assertEqual(self.UNDO_MENU in t.output, count > 1)
                self.assertNotIn(b"Paged diffs:", t.output)
                self.assertEqual(self.diff_blocks(t.output), [])
                t.output = b""
                t.send("y\n")
                t.until(prompt)
                self.assertNotIn(b"[y/N]", t.output)
                self.assertEqual(snapshot(self.root), before)
                if count == 2:
                    self.undo_batch_rule(t, 132, 1, large=True)
            t.output = b""
            t.send("a\n")
            full = self.full_patch_payload(t, 132)
            self.assertEqual(len(self.diff_blocks(full)), 132)
            self.assertNotIn(b"+- Remove last.", full)
            self.assertEqual(full.splitlines().count(b"+- Keep first."), 3)
            self.assertEqual(snapshot(self.root), before)
            t.send("\n")
            t.until("Cancelled. Nothing written.")
            t.exit()
        self.assertEqual(snapshot(self.root), before)

    def test_undo_batch_checks_current_owner_files_and_noop(self):
        for mode in ("invalid_destination", "invalid_source", "valid", "stale", "now_noop"):
            with self.subTest(mode=mode), tempfile.TemporaryDirectory() as tmp:
                self.root = Path(tmp).resolve()
                initial = "# Team\n- Existing rule.\n"
                self.put(self.BATCH_RULES, initial)
                self.put(self.BATCH_CATALOG, "# Empty catalog.\n")
                self.command("sync", "--apply")
                before = snapshot(self.root)
                with Terminal(self.root, size=(24, 80)) as t:
                    self.start(t, "First valid.")
                    self.batch_review(t, 3)
                    self.add_batch_rule(t, "Remove last.", 3, entries=2)
                    self.assertEqual(snapshot(self.root), before)
                    if mode.startswith("invalid_"):
                        if mode == "invalid_destination":
                            path = self.root / "AGENTS.md"
                            path.write_bytes(b"<script>\nOwner private contents\n" + path.read_bytes())
                            error = "close the handwritten HTML block"
                        else:
                            self.put(self.BATCH_RULES, "# Team\n```md\nOwner private contents\n")
                            error = "close the Markdown code fence before adding a rule."
                        owner = snapshot(self.root)
                        t.output = b""
                        t.send("u\n")
                        t.until(error)
                        t.exit(2)
                        self.assertNotIn(b"Owner private contents", t.output)
                        self.assertNotIn(b"Preview:", t.output)
                        self.assertNotIn(b"[y/N]", t.output)
                        self.assertEqual(snapshot(self.root), owner)
                    elif mode == "now_noop":
                        self.put(self.BATCH_RULES, initial + "- First valid.\n")
                        self.command("sync", "--apply")
                        owner = snapshot(self.root)
                        t.output = b""
                        t.send("u\n")
                        t.until("Already up to date. Nothing written.")
                        t.exit()
                        self.assertNotIn(b"[y/N]", t.output)
                        self.assertEqual(snapshot(self.root), owner)
                    else:
                        self.put(self.BATCH_RULES, initial + "- Owner new rule.\n")
                        owner = snapshot(self.root)
                        self.undo_batch_rule(t, 3, 1)
                        self.assertIn(b"+- Owner new rule.", t.output)
                        self.assertNotIn(b"+- Remove last.", t.output)
                        self.assertEqual(snapshot(self.root), owner)
                        if mode == "stale":
                            path = self.root / "CLAUDE.md"
                            path.write_bytes(b"# Owner updated after review\n" + path.read_bytes())
                            owner = snapshot(self.root)
                            t.output = b""
                            t.send("yes\n")
                            t.until("project changed since preview")
                            t.exit(2)
                            self.assertEqual(snapshot(self.root), owner)
                        else:
                            self.confirm_batch(t, 3, owner)
                            self.assert_batch_rule_lines(["Owner new rule.", "First valid."])

    def test_undo_after_output_cap_rejection_removes_last_accepted_entry(self):
        original = "# Team\n- Existing.\n"
        with tempfile.TemporaryDirectory() as tmp:
            self.root = Path(tmp).resolve()
            self.put(self.BATCH_RULES, original + "- First.\n- Second.\n")
            self.put(self.BATCH_CATALOG, "# Empty catalog.\n")
            self.command("sync", "--apply")
            overhead = (self.root / "AGENTS.md").stat().st_size
        with tempfile.TemporaryDirectory() as tmp:
            self.root = Path(tmp).resolve()
            self.put(self.BATCH_RULES, original)
            self.put(self.BATCH_CATALOG, "# Empty catalog.\n")
            header = "# Owner\n"
            prefix = header + "x" * (256 * 1024 - 1 - overhead - len(header) - 1) + "\n"
            self.put("AGENTS.md", prefix)
            self.command("sync", "--apply")
            before = snapshot(self.root)
            with Terminal(self.root, size=(12, 32)) as t:
                self.start(t, "First.")
                self.batch_review(t, 3)
                self.add_batch_rule(t, "Second.", 3, entries=2)
                reference = self.diff_blocks(t.output)
                self.add_batch_rule(t, "Rejected third.", 3, entries=2, message="Previous draft retained.")
                self.assertIn(b"output exceeds 256 KiB", t.output)
                self.assertEqual(self.diff_blocks(t.output), reference)
                self.undo_batch_rule(t, 3, 1)
                self.assertIn(b"+- First.", t.output)
                self.assertNotIn(b"+- Second.", t.output)
                self.assertNotIn(b"+- Rejected third.", t.output)
                self.confirm_batch(t, 3, before)
            self.assertEqual((self.root / self.BATCH_RULES).read_text(), original + "- First.\n")
            self.assertTrue((self.root / "AGENTS.md").read_text().startswith(prefix))

    def test_undo_batch_large_to_small_reveals_exact_compact_diff_again(self):
        original = "\ufeff# Team\r\n- Existing."
        self.put(self.BATCH_RULES, original)
        self.put(self.BATCH_CATALOG, "# Empty catalog.\r\n")
        self.command("sync", "--apply")
        before = snapshot(self.root)
        rules = [f"{i:02} " + "x" * 509 for i in range(1, 12)]
        self.assertTrue(all(len(rule.encode()) == 512 for rule in rules))
        with Terminal(self.root, size=(24, 80)) as t:
            self.start(t, rules[0])
            self.batch_review(t, 3)
            for i, rule in enumerate(rules[1:10], 2):
                self.add_batch_rule(t, rule, 3, entries=i)
            prior = self.diff_blocks(t.output)
            self.add_batch_rule(t, rules[10], 3, entries=11, large=True)
            self.undo_batch_rule(t, 3, 10)
            self.assertEqual(self.diff_blocks(t.output), prior)
            self.assertNotIn(("+- " + rules[10]).encode(), t.output)
            self.assertNotIn(b"Review first", t.output)
            self.confirm_batch(t, 3, before)
        expected = original + "\r\n" + "".join("- " + rule + "\r\n" for rule in rules[:10])
        self.assertEqual((self.root / self.BATCH_RULES).read_bytes(), expected.encode())

    def test_empty_first_rule_cancels(self):
        with Terminal(self.root) as t:
            self.start(t, "")
            t.until("Cancelled.")
            t.exit()
        self.assertFalse(snapshot(self.root))

    def test_apply_matches_preview_preserves_handwritten_and_is_idempotent(self):
        self.put("AGENTS.md", "My own notes\r\n")
        rule = "Test a restored save."
        before = snapshot(self.root)
        with Terminal(self.root) as t:
            self.preview(t, rule)
            self.assertEqual(snapshot(self.root), before)
            self.assertEqual(t.output.count(("+- " + rule).encode()), 3)
            t.send("YES\n")
            t.until("To add another rule, reopen the wizard")
            self.assertIn(b"Applied 5 file change(s)", t.output)
            t.exit()
        self.assertTrue((self.root / "AGENTS.md").read_bytes().startswith(b"My own notes\r\n"))
        self.assertFalse((self.root / ".agents").exists())
        self.assertIn(rule, (self.root / "CLAUDE.md").read_text())
        self.command("doctor")
        completed = snapshot(self.root)
        for text in ("", rule):
            with Terminal(self.root) as t:
                self.start(t, text)
                t.until("Already up to date")
                t.exit()
            self.assertEqual(snapshot(self.root), completed)

    def test_post_apply_points_to_the_editable_rule_and_a_read_only_preview(self):
        notes = {"AGENTS.md": "My Codex notes.\r\n", "CLAUDE.md": "My Claude notes.\n"}
        for name, text in notes.items():
            self.put(name, text)
        original = "List the tested phones."
        updated = "List the tested devices."
        with Terminal(self.root) as t:
            self.preview(t, original)
            # The source appears in the diff too. Test the advice after saving.
            t.output = b""
            t.send("y\n")
            t.until("press Enter at the rule prompt to preview")
            self.assertIn(b"To change a saved rule, edit .skillstencil/rules.md", t.output)
            self.assertIn(b"managed sections of AGENTS.md and CLAUDE.md", t.output)
            t.exit()

        source = self.root / ".skillstencil/rules.md"
        changed = source.read_bytes().replace(original.encode(), updated.encode())
        source.write_bytes(changed)
        before = snapshot(self.root)
        for accept in (False, True):
            with self.subTest(accept=accept), Terminal(self.root) as t:
                self.preview(t, "")
                self.assertIn(b"Preview: 2 file change(s)", t.output)
                self.assertEqual(t.output.splitlines().count(("-- " + original).encode()), 2)
                self.assertEqual(t.output.splitlines().count(("+- " + updated).encode()), 2)
                self.assertEqual(snapshot(self.root), before)
                t.send("y\n" if accept else "\n")
                t.until("Applied 2 file change(s)" if accept else "Cancelled.")
                t.exit()
            if not accept:
                self.assertEqual(snapshot(self.root), before)
        self.assertEqual(source.read_bytes(), changed)
        for name, text in notes.items():
            saved = (self.root / name).read_bytes()
            self.assertTrue(saved.startswith(text.encode()))
            self.assertIn(updated.encode(), saved)
            self.assertNotIn(original.encode(), saved)
        self.command("doctor")

    def test_pasted_markdown_bullet_is_one_rule_in_preview_apply_and_rerun(self):
        rule = "[ ] 실행한 테스트를 기록하세요."
        for marker in ("- ", "* ", "+ "):
            with self.subTest(marker=marker), tempfile.TemporaryDirectory() as sub:
                root = Path(sub).resolve()
                with Terminal(root) as t:
                    self.preview(t, marker + rule)
                    added = ("+- " + rule).encode()
                    self.assertEqual(t.output.splitlines().count(added), 3)
                    self.assertEqual(snapshot(root), {})
                    t.send("y\n")
                    t.until("Applied 5 file change(s)")
                    t.exit()
                for rel in (".skillstencil/rules.md", "AGENTS.md", "CLAUDE.md"):
                    lines = (root / rel).read_text(encoding="utf-8").splitlines()
                    self.assertEqual([line for line in lines if rule in line], ["- " + rule])
                self.command("doctor", "--root", str(root))
                saved = snapshot(root)
                for spelling in (rule, "- " + rule, "* " + rule, "+ " + rule):
                    with Terminal(root) as t:
                        self.start(t, spelling)
                        t.until("Already up to date.")
                        self.assertNotIn(b"[y/N]", t.output)
                        t.exit()
                    self.assertEqual(snapshot(root), saved)

    def test_repeating_exact_legacy_bullet_leaves_synced_files_unchanged(self):
        # Older wizards added "- " to verbatim input, including pasted markers.
        self.put(".skillstencil/skills.tsv", "# Empty catalog.\n")
        for entered in ("- [ ] Verify restores.", "* [ ] Verify restores.",
                        "+ [ ] Verify restores.", "+\t[ ] Verify restores.", "- ..."):
            with self.subTest(entered=entered):
                self.put(".skillstencil/rules.md", f"# Project rules\n- {entered}\n")
                self.command("sync", "--apply")
                before = snapshot(self.root)
                with Terminal(self.root) as t:
                    self.start(t, entered)
                    t.until("Nothing written.")
                    self.assertIn(b"Already up to date.", t.output)
                    self.assertNotIn(b"[y/N]", t.output)
                    t.exit()
                self.assertEqual(snapshot(self.root), before)

    def test_adding_rule_does_not_flatten_handwritten_nested_entries(self):
        rule = "[ ] Verify restores."
        original = f"# My checklist\n- QA steps:\n  - {rule}\n- Example:\n  ```text\n  - * {rule}\n"
        self.put(".skillstencil/rules.md", original)
        self.put(".skillstencil/skills.tsv", "# Empty catalog.\n")
        self.command("sync", "--apply")
        before = snapshot(self.root)
        with Terminal(self.root) as t:
            self.preview(t, "* " + rule)
            self.assertEqual(snapshot(self.root), before)
            self.assertEqual(t.output.splitlines().count(("+- " + rule).encode()), 3)
            t.send("y\n")
            t.until("Applied 3 file change(s)")
            t.exit()
        expected = (original + "- " + rule + "\n").encode()
        self.assertEqual((self.root / ".skillstencil/rules.md").read_bytes(), expected)
        for rel in ("AGENTS.md", "CLAUDE.md"):
            self.assertIn(expected, (self.root / rel).read_bytes())
        self.command("doctor")

    def test_fenced_code_examples_do_not_count_as_saved_rules(self):
        rule = "[ ] Verify restores."
        self.put(".skillstencil/skills.tsv", "# Empty catalog.\n")
        cases = (("# Examples\n", "```text", "```"),
                 ("# Examples\n", " ```text", "```"),
                 ("-  Not a parent of this fence.\n", "  ```text", "   ```"),
                 ("* * *\n", "   ~~~~text\n   ~~~", "  ~~~~~ \t"))
        for prefix, opening, closing in cases:
            with self.subTest(opening=opening):
                original = f"{prefix}{opening}\n- {rule}\n- * {rule}\n{closing}\n"
                self.put(".skillstencil/rules.md", original)
                self.command("sync", "--apply")
                before = snapshot(self.root)
                with Terminal(self.root) as t:
                    self.start(t, "* " + rule)
                    t.until("Nothing written.")
                    self.assertIn(b"Preview: 3 file change(s)", t.output)
                    t.until("[y/N]")
                    self.assertEqual(snapshot(self.root), before)
                    t.send("y\n")
                    t.until("Applied 3 file change(s)")
                    t.exit()
                expected = (original + "- " + rule + "\n").encode()
                self.assertEqual((self.root / ".skillstencil/rules.md").read_bytes(), expected)
                for rel in ("AGENTS.md", "CLAUDE.md"):
                    self.assertIn(expected, (self.root / rel).read_bytes())
                self.command("doctor")

    def test_unclosed_handwritten_destination_fence_blocks_wizard_then_recovers(self):
        name = "CLAUDE.md"
        original = "\ufeff# Scratch\r\n\r\n  ~~~~text\r\nPrivate example.\r\n  ~~~\r\n"
        self.put(name, original)
        before = snapshot(self.root)
        rule = "Record the device you tested."
        with Terminal(self.root) as t:
            self.start(t, rule)
            t.until("Nothing written.")
            self.assertIn(b"CLAUDE.md: close the handwritten Markdown code fence opened at line 3", t.output)
            self.assertNotIn(b"Preview:", t.output)
            self.assertNotIn(b"[y/N]", t.output)
            self.assertNotIn(b"Private example.", t.output)
            t.exit(2)
        self.assertEqual(snapshot(self.root), before)
        fixed = original + "~~~~\r\n"
        self.put(name, fixed)
        before = snapshot(self.root)
        with Terminal(self.root) as t:
            self.preview(t, rule)
            self.assertEqual(snapshot(self.root), before)
            t.send("y\n")
            t.until("Applied 5 file change(s)")
            t.exit()
        self.assertTrue((self.root / name).read_bytes().startswith(fixed.encode()))
        self.command("doctor")

    def test_unclosed_code_example_cannot_hide_a_new_rule(self):
        self.put(".skillstencil/skills.tsv", "# Empty catalog.\n")
        for indent in range(4):
            with self.subTest(indent=indent):
                self.put(".skillstencil/rules.md", f"# Example\n{' ' * indent}```text\n- Old example.\n")
                self.command("sync", "--apply")
                before = snapshot(self.root)
                with Terminal(self.root) as t:
                    self.start(t, "* [ ] Verify restores.")
                    t.until("Nothing written.")
                    self.assertIn(b"close the Markdown code fence", t.output)
                    self.assertNotIn(b"[y/N]", t.output)
                    t.exit(2)
                self.assertEqual(snapshot(self.root), before)

    def test_unclosed_note_reports_its_line_then_recovers_without_rewriting_notes(self):
        private = "EDITOR_NOTE_NOT_FOR_TERMINAL"
        rule = "Record the device you tested."
        original = "# Notes\r\n\r\n  <!-- " + private + "\r\nstill drafting"
        self.put(".skillstencil/rules.md", original)
        self.put(".skillstencil/skills.tsv", "# No skills.\r\n")
        self.command("sync", "--apply")
        before = snapshot(self.root)
        with Terminal(self.root) as t:
            self.start(t, rule)
            t.until("Nothing written.")
            self.assertIn(b".skillstencil/rules.md:3:", t.output)
            self.assertIn(b"close the HTML comment with -->", t.output)
            self.assertNotIn(private.encode(), t.output)
            self.assertNotIn(b"Preview:", t.output)
            self.assertNotIn(b"[y/N]", t.output)
            t.exit(2)
        self.assertEqual(snapshot(self.root), before)

        # The author closes their own note. The retry still requires confirmation.
        fixed = original + "\r\n-->\r\n"
        self.put(".skillstencil/rules.md", fixed)
        before = snapshot(self.root)
        for apply in (False, True):
            with Terminal(self.root) as t:
                self.preview(t, rule)
                self.assertEqual(snapshot(self.root), before)
                t.send("y\n" if apply else "\n")
                t.until("Applied 3 file change(s)" if apply else "Cancelled.")
                t.exit()
            if not apply:
                self.assertEqual(snapshot(self.root), before)
        expected = fixed + "- " + rule + "\r\n"
        self.assertEqual((self.root / ".skillstencil/rules.md").read_bytes(), expected.encode())
        for name in ("AGENTS.md", "CLAUDE.md"):
            self.assertIn(expected.replace("\r\n", "\n").encode(), (self.root / name).read_bytes())
        self.command("doctor")
        applied = snapshot(self.root)
        with Terminal(self.root) as t:
            self.start(t, rule)
            t.until("Already up to date.")
            t.exit()
        self.assertEqual(snapshot(self.root), applied)

    def test_unfinished_terminal_child_comment_blocks_append_then_recovers(self):
        private = "EDITOR_NOTE_NOT_FOR_TERMINAL"
        rule = "Record the device you tested."
        cases = (("# Notes\n- Existing task.\n  <!-- ", "\n", "", 3),
                 ("\ufeff* First item.\r\n   <!-- ", "\r\n", "", 2),
                 ("\ufeff# Notes\r\n+ 기존 규칙.\r\n     <!-- ", "\r\n", "\r\n\r\n", 3),
                 ("1. Existing task.\n    <!-- ", "\n", "", 2),
                 ("# Notes\n- Existing task.\n\n  <!-- ", "\n", "", 4),
                 ("\ufeff* First item.\r\n\r\n   <!-- ", "\r\n", "", 3),
                 ("\ufeff# Notes\r\n+ 기존 규칙.\r\n \t\r\n\r\n     <!-- ",
                  "\r\n", "\r\n\r\n", 5),
                 ("1. Existing task.\n\n    <!-- ", "\n", "", 3),
                 ("# Heading\n1. Existing task.\n\n    <!-- ", "\n", "", 4),
                 ("# Heading\n2) Existing task.\n\n    <!-- ", "\n", "", 4),
                 ("# Heading\n123) Existing task.\n\n        <!-- ", "\n", "", 4),
                 ("Standalone paragraph.\n1. Existing task.\n\n    <!-- ", "\n", "", 4),
                 ("Standalone paragraph.\n01. Existing task.\n\n     <!-- ", "\n", "", 4),
                 ("Standalone paragraph.\n2. Not a list.\n\n   <!-- ", "\n", "", 4),
                 ("\ufeff# Not a heading.\r\n2. Not a list.\r\n\r\n   <!-- ",
                  "\r\n", "", 4),
                 ("123456789) Existing task.\r\n\r\n           <!-- ",
                  "\r\n", "", 3),
                 ("4. Earlier item.\r\n\r\n123456789) Existing task.\r\n           <!-- ",
                  "\r\n", "\r\n\r\n", 4))
        rules = self.root / ".skillstencil/rules.md"
        for prefix, nl, trailing, line in cases:
            with self.subTest(line=line, newline=nl):
                start = prefix + private
                self.put(".skillstencil/rules.md", start + trailing)
                self.put(".skillstencil/skills.tsv", "# No skills." + nl)
                self.command("sync", "--apply")
                broken = snapshot(self.root)
                with Terminal(self.root) as t:
                    self.start(t, rule)
                    t.until("Nothing written.")
                    error = f".skillstencil/rules.md:{line}: close the nested HTML comment with -->"
                    self.assertIn(error.encode(), t.output)
                    self.assertIn(b"on the same line before adding a rule", t.output)
                    self.assertNotIn(private.encode(), t.output)
                    self.assertNotIn(b"Preview:", t.output)
                    self.assertNotIn(b"[y/N]", t.output)
                    t.exit(2)
                self.assertEqual(snapshot(self.root), broken)

                # Close the note on its opening line without touching the existing item.
                fixed = start + " -->" + (trailing or nl)
                self.put(".skillstencil/rules.md", fixed)
                before = snapshot(self.root)
                for apply in (False, True):
                    with Terminal(self.root) as t:
                        self.preview(t, rule)
                        self.assertEqual(snapshot(self.root), before)
                        t.send("y\n" if apply else "\n")
                        t.until("Applied 3 file change(s)" if apply else "Cancelled.")
                        t.exit()
                    if not apply:
                        self.assertEqual(snapshot(self.root), before)
                expected = fixed + "- " + rule + nl
                self.assertEqual(rules.read_bytes(), expected.encode())
                for name in ("AGENTS.md", "CLAUDE.md"):
                    self.assertIn(expected.replace("\r\n", "\n").encode(),
                                  (self.root / name).read_bytes())
                self.command("doctor")
                saved = snapshot(self.root)
                with Terminal(self.root) as t:
                    self.start(t, rule)
                    t.until("Already up to date.")
                    t.exit()
                self.assertEqual(snapshot(self.root), saved)

    def test_literal_or_closed_child_comments_do_not_block_append(self):
        cases = (
            "\ufeff1. Not a list in the generated section.\n    <!-- escaped there\n",
            "987654321. Existing task.\n          <!-- indentation gap\n",
            "1. Existing task.\n       <!-- literal indented code\n",
            "Standalone paragraph.\n2. Not a list.\n\n    <!-- literal indented code\n",
            "Standalone paragraph.\n2. Still a paragraph.\n3. Still paragraph.\n\n    <!-- literal\n",
            "\ufeff# Not a heading in generated section.\n2. Not a list.\n\n    <!-- literal\n",
            "\ufeff- Not a list in the generated section.\n    <!-- escaped there\n",
            "\ufeff+ Not a list in the generated section.\n     <!-- escaped there\n",
            "- Existing task.\n      <!-- not a raw block\n",
            "- Existing task.\n\n      <!-- literal indented code\n",
            "-     Literal indented code\n      <!-- literal\n",
            "- ```md\n  <!-- literal in a fenced child\n",
            "- Existing task.\n  ```md\n  <!-- literal in a fenced child\n  ```\n",
            "```md\n- Not a Markdown list.\n  <!-- literal in a root fence\n```\n",
            "- Existing task.\n  <!-- closed -->\n",
            "- Existing task.\n  <!-- closed across\n  lines -->\n",
            "- Existing task.\n  <!-->\n",
            "- Existing task.\n  <!-- closed --!>\n",
        )
        self.put(".skillstencil/skills.tsv", "# No skills.\n")
        for original in cases:
            with self.subTest(original=original):
                self.put(".skillstencil/rules.md", original)
                self.command("sync", "--apply")
                before = snapshot(self.root)
                with Terminal(self.root) as t:
                    self.preview(t, "Report skipped tests.")
                    self.assertEqual(snapshot(self.root), before)
                    t.send("\n")
                    t.until("Cancelled.")
                    t.exit()
                self.assertEqual(snapshot(self.root), before)

    def test_adjacent_comment_reopen_blocks_writes_until_manually_closed(self):
        private = "EDITOR_NOTE_NOT_FOR_TERMINAL"
        rule = "Record the device you tested."
        cases = (("# Notes\n<!-- first note -->\t<!-- ", "\n", 2, True),
                 ("\ufeff# Notes\r\n<!-- first note\r\nContinued.\r\n"
                  "  --> <!-- closed note -->\t<!-- ", "\r\n", 4, False))
        for prefix, nl, line, close_inline in cases:
            with self.subTest(line=line, newline=nl):
                comment_body = private if close_inline else private + nl + "Still drafting."
                original = prefix + comment_body
                self.put(".skillstencil/rules.md", original)
                self.put(".skillstencil/skills.tsv", "# No skills." + nl)
                self.command("sync", "--apply")
                # After the first block's close, Markdown may escape a later bare
                # "-->" even though it would close an ordinary raw comment block.
                for broken_source in (original, original + nl + "-->" + nl):
                    self.put(".skillstencil/rules.md", broken_source)
                    broken = snapshot(self.root)
                    with Terminal(self.root) as t:
                        self.start(t, rule)
                        t.until("Nothing written.")
                        self.assertIn(f".skillstencil/rules.md:{line}:".encode(), t.output)
                        self.assertIn(b"close the reopened HTML comment with --> on the same line",
                                      t.output)
                        self.assertNotIn(private.encode(), t.output)
                        self.assertNotIn(b"Preview:", t.output)
                        self.assertNotIn(b"[y/N]", t.output)
                        t.exit(2)
                    self.assertEqual(snapshot(self.root), broken)

                # Close a one-line note inline, or start a separate Markdown
                # comment block to preserve the contents of a multiline note.
                if close_inline:
                    fixed = original + " -->" + nl
                else:
                    fixed = (prefix.removesuffix("<!-- ") + nl + "<!-- " + comment_body
                             + nl + "-->" + nl)
                self.put(".skillstencil/rules.md", fixed)
                before = snapshot(self.root)
                for apply in (False, True):
                    with Terminal(self.root) as t:
                        self.preview(t, rule)
                        self.assertEqual(snapshot(self.root), before)
                        t.send("y\n" if apply else "\n")
                        t.until("Applied 3 file change(s)" if apply else "Cancelled.")
                        t.exit()
                    if not apply:
                        self.assertEqual(snapshot(self.root), before)
                expected = fixed + "- " + rule + nl
                self.assertEqual((self.root / ".skillstencil/rules.md").read_bytes(),
                                 expected.encode())
                for name in ("AGENTS.md", "CLAUDE.md"):
                    expected_lines = expected.replace("\r\n", "\n").encode()
                    self.assertIn(expected_lines, (self.root / name).read_bytes())
                self.command("doctor")
                applied = snapshot(self.root)
                with Terminal(self.root) as t:
                    self.start(t, rule)
                    t.until("Already up to date.")
                    t.exit()
                self.assertEqual(snapshot(self.root), applied)

    def test_closed_adjacent_comments_and_comment_like_attributes_allow_preview(self):
        cases = ("<!-- first --><!-- second --> <!-- third -->",
                 '<!-- note --> <span title="<!-- literal">Text</span>')
        self.put(".skillstencil/skills.tsv", "# No skills.\n")
        for comments in cases:
            with self.subTest(comments=comments):
                self.put(".skillstencil/rules.md", "# Notes\n" + comments + "\n")
                self.command("sync", "--apply")
                before = snapshot(self.root)
                with Terminal(self.root) as t:
                    self.preview(t, "Report skipped tests.")
                    self.assertEqual(snapshot(self.root), before)
                    t.send("\n")
                    t.until("Cancelled.")
                    t.exit()
                self.assertEqual(snapshot(self.root), before)

    def test_bom_prefixed_first_line_unfinished_comment_preserves_source_bytes(self):
        note = "\ufeff<!-- scratch notes\r\n"
        self.put(".skillstencil/rules.md", note)
        self.put(".skillstencil/skills.tsv", "# No skills.\n")
        self.command("sync", "--apply")
        before = snapshot(self.root)
        with Terminal(self.root) as t:
            self.start(t, "Report any skipped tests.")
            t.until("Nothing written.")
            self.assertIn(b".skillstencil/rules.md:1: close the HTML comment with -->", t.output)
            self.assertNotIn(b"[y/N]", t.output)
            t.exit(2)
        self.assertEqual(snapshot(self.root), before)

    def test_fence_markers_inside_a_comment_do_not_block_an_unrelated_rule(self):
        original = "# Notes\n<!-- An example shown to editors only:\n```text\nnot a fence\n-->\n"
        self.put(".skillstencil/rules.md", original)
        self.put(".skillstencil/skills.tsv", "# Empty catalog.\n")
        self.command("sync", "--apply")
        before = snapshot(self.root)
        rule = "[ ] Verify restores."
        with Terminal(self.root) as t:
            self.start(t, "* " + rule)
            t.until("Nothing written.")
            self.assertIn(b"Preview: 3 file change(s)", t.output)
            t.until("[y/N]")
            self.assertEqual(snapshot(self.root), before)
            t.send("y\n")
            t.until("Applied 3 file change(s)")
            t.exit()
        self.assertEqual((self.root / ".skillstencil/rules.md").read_bytes(),
                         (original + "- " + rule + "\n").encode())
        self.command("doctor")

    def test_spaced_thematic_break_is_not_stripped_as_a_bullet(self):
        with Terminal(self.root) as t:
            self.preview(t, "* * *")
            self.assertEqual(t.output.splitlines().count(b"+- * * *"), 3)
            self.assertEqual(snapshot(self.root), {})
            t.send("y\n")
            t.until("Applied 5 file change(s)")
            t.exit()
        self.assertTrue((self.root / ".skillstencil/rules.md").read_bytes().endswith(b"- * * *\n"))

    def test_override_advisory_before_consent_and_on_unchanged_rerun(self):
        override = self.root / "AGENTS.override.md"
        # Its contents are private and need not even be valid text.
        original = b"OVERRIDE_MUST_NOT_BE_READ_OR_PRINTED\xff\n"
        override.write_bytes(original)
        before = snapshot(self.root)
        rule = "Mention the tests you ran."
        with Terminal(self.root) as t:
            self.preview(t, rule)
            self.assertIn(b"AGENTS.override.md is nonempty", t.output)
            self.assertIn(b"may take precedence", t.output)
            self.assertNotIn(b"OVERRIDE_MUST_NOT_BE_READ_OR_PRINTED", t.output)
            self.assertEqual(snapshot(self.root), before)
            t.send("\n")
            t.until("Cancelled.")
            t.exit()
        self.assertEqual(snapshot(self.root), before)
        with Terminal(self.root) as t:
            self.preview(t, rule)
            t.send("y\n")
            t.until("managed sections of AGENTS.md and CLAUDE.md.")
            self.assertIn(b"Applied 5 file change(s)", t.output)
            t.exit()
        self.assertEqual(override.read_bytes(), original)
        self.assertIn(rule, (self.root / "AGENTS.md").read_text())
        self.assertIn(rule, (self.root / "CLAUDE.md").read_text())
        completed = snapshot(self.root)
        with Terminal(self.root) as t:
            self.start(t, "")
            t.until("Already up to date.")
            self.assertIn(b"may take precedence", t.output)
            self.assertNotIn(b"[y/N]", t.output)
            t.exit()
        self.assertEqual(snapshot(self.root), completed)

    def test_planned_budget_advisory_and_ordinary_project(self):
        for count, expected_note in ((0, False), (32 * 1024, True)):
            with self.subTest(prefix_bytes=count), tempfile.TemporaryDirectory() as tmp:
                self.root = Path(tmp).resolve()
                # No override advisory for an empty root override.
                self.put("AGENTS.override.md", "")
                self.put("AGENTS.md", "p" * count + "\n")
                before = snapshot(self.root)
                with Terminal(self.root) as t:
                    self.preview(t, "Report the result.")
                    self.assertEqual(b"Codex note:" in t.output, expected_note)
                    if expected_note:
                        self.assertIn(b"starts beyond the default 32 KiB", t.output)
                    t.send("\n")
                    t.until("Cancelled.")
                    t.exit()
                self.assertEqual(snapshot(self.root), before)

    def test_existing_catalog_and_skill_remain_intact_and_drift_can_be_synced(self):
        self.command("init", "--apply")
        rule = "Recreate the last saved game."
        src = self.root / ".skillstencil/rules.md"
        original = src.read_bytes().replace(b"\n", b"\r\n")
        src.write_bytes(original)
        catalog = (self.root / ".skillstencil/skills.tsv").read_bytes()
        with Terminal(self.root) as t:
            self.preview(t, rule)
            self.assertIn(b".agents/skills/review-patch/SKILL.md", t.output)
            self.assertNotIn(b"This step installs no skills.", t.output)
            t.send("y\n")
            t.until("Applied ")
            t.exit()
        self.assertEqual(src.read_bytes(), original + f"- {rule}\r\n".encode())
        self.assertEqual((self.root / ".skillstencil/skills.tsv").read_bytes(), catalog)
        self.command("doctor")
        self.put(".skillstencil/rules.md", "Use the newer rule.\n")
        with Terminal(self.root) as t:
            self.preview(t, "")
            t.send("y\n")
            t.until("Applied 2 file change(s)")
            t.exit()
        self.command("doctor")

    def test_missing_sources_report_recovery_before_rule_entry(self):
        with Terminal(self.root) as t:
            self.preview(t, "Report the test results.")
            t.send("y\n")
            t.until("Applied ")
            t.exit()
        rules = self.root / ".skillstencil/rules.md"
        catalog = self.root / ".skillstencil/skills.tsv"
        complete = snapshot(self.root)
        for missing in ((rules,), (catalog,), (rules, catalog)):
            with self.subTest(missing=missing):
                for path in missing:
                    path.unlink()
                before = snapshot(self.root)
                with Terminal(self.root) as t:
                    t.until("preview skillstencil sync")
                    t.exit(2)
                    self.assertIn(b"version control or a backup", t.output)
                    for path in missing:
                        self.assertIn(os.fsencode(path.relative_to(self.root)), t.output)
                    self.assertNotIn(b"Rule (one line", t.output)
                    self.assertNotIn(b"[y/N]", t.output)
                self.assertEqual(snapshot(self.root), before)
                for path in missing:
                    path.write_bytes(complete[path.relative_to(self.root)])
                with Terminal(self.root) as t:
                    self.start(t, "")
                    t.until("Already up to date.")
                    t.exit()
                self.assertEqual(snapshot(self.root), complete)

    def test_concurrent_edit_after_preview_aborts_before_first_write(self):
        with Terminal(self.root) as t:
            self.preview(t, "List tests.")
            self.put("CLAUDE.md", "Written after preview.\n")
            now = snapshot(self.root)
            t.send("y\n")
            t.until("changed since preview")
            t.exit(2)
        self.assertEqual(snapshot(self.root), now)

    def test_listed_case_alias_create_conflict_is_rechecked_at_wizard_review(self):
        for adapter in (".agents/skills", ".claude/skills"):
            for stage in ("first", "confirm", "additional"):
                with self.subTest(adapter=adapter, stage=stage), tempfile.TemporaryDirectory() as tmp:
                    self.root = Path(tmp).resolve()
                    self.command("init", "--apply")
                    self.command("sync", "--apply")
                    parent = self.root / adapter
                    canonical = parent / "review-patch"
                    alias = parent / "Review-Patch"
                    original = (canonical / "SKILL.md").read_bytes()

                    def rename():
                        intermediate = parent / "__skillstencil_case_move"
                        canonical.rename(intermediate)
                        intermediate.rename(alias)
                        self.assertIn(alias.name, [p.name for p in parent.iterdir()])
                        try:
                            (canonical / "SKILL.md").lstat()
                        except FileNotFoundError:
                            return False
                        return True

                    diagnostic = (f"{adapter}/Review-Patch/SKILL.md: retained managed skill uses a case-variant folder "
                                  f"and canonical destination {adapter}/review-patch/SKILL.md is missing.")
                    with Terminal(self.root) as t:
                        if stage == "first":
                            resolved = rename()
                            before = snapshot(self.root)
                            self.start(t, "Check the pending rule.")
                        else:
                            self.preview(t, "Check the pending rule.")
                            if stage == "additional":
                                t.send("m\n")
                                t.until(self.BATCH_ADD)
                            t.output = b""
                            resolved = rename()
                            before = snapshot(self.root)
                            t.send("y\n" if stage == "confirm" else "Check the next rule too.\n")

                        if not resolved:
                            t.until(diagnostic)
                            t.exit(2)
                            self.assertIn(b"No files changed.", t.output)
                            self.assertNotIn(b"[y/N]", t.output)
                            self.assertNotIn(b"Applied", t.output)
                            self.assertEqual(snapshot(self.root), before)
                            self.assertFalse((canonical / "SKILL.md").exists())
                        elif stage == "confirm":
                            # Spelling resolves to the already disclosed file, not
                            # a new path; the ordinary rule-only apply still works.
                            t.until("Applied 3 file change(s)")
                            t.exit()
                        else:
                            t.until("[y/N]")
                            t.send("\n")
                            t.until("Cancelled.")
                            t.exit()
                            self.assertEqual(snapshot(self.root), before)
                    self.assertEqual((alias / "SKILL.md").read_bytes(), original)
                    if resolved:
                        self.command("doctor")

    def test_input_conflict_or_link_prevents_partial_application(self):
        for case in ("invalid-existing", "skill-collision", "symlink", "orphan", "edited", "partial", "invalid-entry"):
            with self.subTest(case=case), tempfile.TemporaryDirectory() as sub:
                self.root = Path(sub).resolve()
                rule = "List tests."
                if case in ("invalid-existing", "skill-collision", "edited"):
                    self.command("init", "--apply")
                if case == "invalid-existing":
                    self.put(".skillstencil/rules.md", "@invalid-import\n")
                elif case == "skill-collision":
                    self.put(".claude/skills/review-patch/SKILL.md", "I wrote this.\n")
                elif case == "symlink":
                    (self.root / "CLAUDE.md").symlink_to(self.root / "missing")
                elif case == "orphan":
                    self.put("AGENTS.md", "<!-- skillstencil:end -->\n")
                elif case == "edited":
                    self.command("sync", "--apply")
                    path = self.root / "AGENTS.md"
                    path.write_bytes(path.read_bytes().replace(b"Working agreements", b"Custom agreements"))
                elif case == "partial":
                    self.put(".skillstencil/rules.md", "No catalog.\n")
                else:
                    rule = "@no-import"
                before = snapshot(self.root)
                with Terminal(self.root) as t:
                    if case not in ("symlink", "orphan", "partial"):
                        self.start(t, rule)
                    t.until("skillstencil: ")
                    t.exit(2)
                    self.assertNotIn(b"[y/N]", t.output)
                self.assertEqual(snapshot(self.root), before)

    @unittest.skipUnless(shutil.which("cargo"), "source demonstration needs Cargo")
    def test_source_demo_uses_disposable_project_and_real_consent(self):
        script = Path(__file__).resolve().parents[1] / "examples" / "try-wizard.sh"
        self.put("AGENTS.md", "Existing project notes.\n")
        caller = snapshot(self.root)
        rule = "재현 절차를 PR에 적어 주세요."
        for confirm in (False, True):
            with self.subTest(confirm=confirm), tempfile.TemporaryDirectory(prefix="demo test ") as tmp:
                env = dict(os.environ, TMPDIR=tmp, CARGO_TARGET_DIR="relative-build")
                cmd = ["sh", str(script)]
                # Redirection is not consent, even when the input contains a literal yes.
                piped = subprocess.run(cmd, cwd=self.root, env=env, input=b"demo\nyes\n",
                                       capture_output=True, timeout=10)
                self.assertEqual(piped.returncode, 2)
                self.assertEqual(list(Path(tmp).iterdir()), [])
                if confirm:
                    env["CARGO_BUILD_TARGET"] = "wasm32-unknown-unknown"
                    # Cargo can select a compiler other than the one on PATH.
                    compiler = shutil.which(env.get("RUSTC") or env.get("CARGO_BUILD_RUSTC") or "rustc")
                    if compiler:
                        shim = Path(tmp) / "path" / "rustc"
                        shim.parent.mkdir()
                        shim.write_text("#!/bin/sh\nexit 1\n")
                        shim.chmod(0o755)
                        env.pop("RUSTC", None)
                        env["CARGO_BUILD_RUSTC"] = os.path.abspath(compiler)
                        env["PATH"] = str(shim.parent) + os.pathsep + env["PATH"]
                with Terminal(self.root, cmd, env) as t:
                    t.until("Rule (one line", timeout=90)  # fresh offline release build
                    demo, = Path(tmp).glob("skillstencil-demo.*/project")
                    self.assertIn(os.fsencode(demo.resolve()), t.output)
                    t.send(rule + "\n")
                    t.until("[y/N]")
                    self.assertEqual(snapshot(demo), {})
                    t.send("y\n" if confirm else "\n")
                    t.until("To add another rule" if confirm else "Cancelled.")
                    t.exit()
                if confirm:
                    files = {str(p.relative_to(demo)) for p in demo.rglob("*") if p.is_file()}
                    self.assertEqual(files, {".skillstencil/rules.md", ".skillstencil/skills.tsv",
                                             ".skillstencil/generated.tsv", "AGENTS.md", "CLAUDE.md"})
                    for rel in (".skillstencil/rules.md", "AGENTS.md", "CLAUDE.md"):
                        self.assertIn(rule, (demo / rel).read_text(encoding="utf-8"))
                else:
                    self.assertEqual(snapshot(demo), {})
                self.assertEqual(snapshot(self.root), caller)

    def test_editor_resaved_root_files_keep_their_bom_and_line_endings(self):
        with Terminal(self.root) as t:
            self.preview(t, "List the tests you ran.")
            t.send("y\n")
            t.until("Applied 5 file change(s)")
            t.exit()
        bom = b"\xef\xbb\xbf"
        targets = ((self.root / "AGENTS.md", b"\n"), (self.root / "CLAUDE.md", b"\r\n"))
        for path, nl in targets:
            path.write_bytes(bom + path.read_bytes().replace(b"\n", nl) + b"Handwritten notes." + nl)
        original = snapshot(self.root)
        with Terminal(self.root) as t:
            self.start(t, "")
            t.until("Already up to date.")
            t.exit()
        self.command("doctor")
        self.assertEqual(snapshot(self.root), original)

        rule = "실행한 기기를 기록하세요."
        for apply in (False, True):
            with self.subTest(apply=apply), Terminal(self.root) as t:
                self.preview(t, rule)
                self.assertEqual(t.output.splitlines().count(("+- " + rule).encode()), 3)
                self.assertEqual(snapshot(self.root), original)
                t.send("y\n" if apply else "\n")
                t.until("Applied 3 file change(s)" if apply else "Cancelled.")
                t.exit()
            if not apply:
                self.assertEqual(snapshot(self.root), original)
        for path, nl in targets:
            saved = path.read_bytes()
            self.assertTrue(saved.startswith(bom + b"<!-- skillstencil:rules:v1 "))
            self.assertEqual(saved.count(bom), 1)
            self.assertIn(nl + ("- " + rule).encode() + nl, saved)
            self.assertTrue(saved.endswith(nl + b"Handwritten notes." + nl))
            self.assertEqual(saved.count(b"\r\n"), saved.count(b"\n") if nl == b"\r\n" else 0)
        self.command("doctor")

    def test_editor_saved_catalog_is_not_rewritten_by_the_wizard(self):
        self.command("init", "--apply")
        catalog = self.root / ".skillstencil/skills.tsv"
        original = b"\xef\xbb\xbf" + catalog.read_bytes().replace(b"\n", b"\r\n")
        catalog.write_bytes(original)
        before = snapshot(self.root)
        rule = "Review mobile saves."
        for confirm in (False, True):
            with Terminal(self.root) as t:
                self.preview(t, rule)
                self.assertEqual(snapshot(self.root), before)
                t.send("y\n" if confirm else "\n")
                t.until("Applied " if confirm else "Cancelled.")
                t.exit()
            if not confirm:
                self.assertEqual(snapshot(self.root), before)
        self.assertEqual(catalog.read_bytes(), original)
        for name in ("AGENTS.md", "CLAUDE.md"):
            self.assertIn(rule, (self.root / name).read_text())
        self.command("doctor")

    def test_handwritten_root_bullets_are_reusable_without_reformatting(self):
        rule = "[ ] 기기 이름을 기록하세요."
        self.put(".skillstencil/skills.tsv", "# No skills.\r\n")
        for indent in range(4):
            for mark in "-*+":
                for gap in (" ", "\t"):
                    with self.subTest(indent=indent, mark=mark, gap=gap):
                        self.put(".skillstencil/rules.md",
                                 f"# Handwritten notes\r\n\r\n{' ' * indent}{mark}{gap}{rule}\r\n")
                        self.command("sync", "--apply")
                        before = snapshot(self.root)
                        for entered in (rule, "* " + rule):
                            with Terminal(self.root) as t:
                                self.start(t, entered)
                                t.until("Nothing written.")
                                self.assertIn(b"Already up to date.", t.output)
                                self.assertNotIn(b"Preview:", t.output)
                                t.exit()
                            self.assertEqual(snapshot(self.root), before)

    def test_handwritten_duplicate_still_previews_only_unsynced_outputs(self):
        rule = "Record the tested device."
        self.put(".skillstencil/skills.tsv", "# No skills.\r\n")
        self.put(".skillstencil/rules.md", "# Starting notes\r\n")
        self.command("sync", "--apply")
        # No heading, no final newline; the source spelling is the user's.
        original = "\ufeff   +\t" + rule + "  "
        self.put(".skillstencil/rules.md", original)
        before = snapshot(self.root)
        for apply in (False, True):
            with Terminal(self.root) as t:
                self.preview(t, rule)
                self.assertIn(b"Preview: 2 file change(s)", t.output)
                self.assertNotIn(b"update  .skillstencil/rules.md", t.output)
                self.assertEqual(snapshot(self.root), before)
                t.send("yes\n" if apply else "\n")
                t.until("Applied 2 file change(s)" if apply else "Cancelled.")
                t.exit()
            if not apply:
                self.assertEqual(snapshot(self.root), before)
        self.assertEqual((self.root / ".skillstencil/rules.md").read_bytes(), original.encode())
        self.command("doctor")
        saved = snapshot(self.root)
        with Terminal(self.root) as t:
            self.start(t, "* " + rule)
            t.until("Already up to date.")
            t.exit()
        self.assertEqual(snapshot(self.root), saved)

    def test_root_rule_after_atx_list_item_and_outside_paragraph_is_reused(self):
        original = "- # Example heading\nOrdinary text outside the list.\n  * Run tests.\n"
        self.put(".skillstencil/rules.md", original)
        self.put(".skillstencil/skills.tsv", "# No skills.\n")
        self.command("sync", "--apply")
        before = snapshot(self.root)
        with Terminal(self.root) as t:
            self.start(t, "Run tests.")
            t.until("Already up to date.")
            self.assertNotIn(b"Preview:", t.output)
            t.exit()
        self.assertEqual(snapshot(self.root), before)

    def test_atx_list_item_keeps_its_children_and_lazy_paragraphs(self):
        for prefix in (
            "- # Example heading\n",
            "- # Example heading\n  An indented paragraph.\nA lazy continuation.\n",
            "- An ordinary paragraph.\nA lazy continuation.\n",
            "- #Not a heading.\nA lazy continuation.\n",
            "- ####### Too many hashes.\nA lazy continuation.\n",
        ):
            with self.subTest(prefix=prefix):
                original = prefix + "  * Run tests.\n"
                self.put(".skillstencil/rules.md", original)
                self.put(".skillstencil/skills.tsv", "# No skills.\n")
                self.command("sync", "--apply")
                before = snapshot(self.root)
                with Terminal(self.root) as t:
                    self.preview(t, "Run tests.")
                    self.assertEqual(snapshot(self.root), before)
                    t.send("yes\n")
                    t.until("Applied 3 file change(s)")
                    t.exit()
                self.assertEqual((self.root / ".skillstencil/rules.md").read_bytes(),
                                 (original + "- Run tests.\n").encode())

    def test_non_rules_do_not_suppress_preview_or_addition(self):
        rule = "Record the device."
        # Each spelling is visible here only as an example, not as a root item.
        original = (
            "# Examples\r\n"
            f"- Parent:\r\n  * {rule}\r\n"
            f"1. More examples:\r\n   +\t{rule}\r\n"
            f"~~~md\r\n   * {rule}\r\n~~~\r\n"
            f"<!-- old note\r\n+ {rule}\r\n-->\r\n"
            f"    - {rule}\r\n"
            f"* + {rule}\r\n"
        )
        self.put(".skillstencil/rules.md", original)
        self.put(".skillstencil/skills.tsv", "# No skills.\r\n")
        self.command("sync", "--apply")
        before = snapshot(self.root)
        for apply in (False, True):
            with Terminal(self.root) as t:
                self.preview(t, "+ " + rule)
                self.assertEqual(snapshot(self.root), before)
                t.send("yes\n" if apply else "\n")
                t.until("Applied 3 file change(s)" if apply else "Cancelled.")
                t.exit()
            if not apply:
                self.assertEqual(snapshot(self.root), before)
        expected = original + "- " + rule + "\r\n"
        self.assertEqual((self.root / ".skillstencil/rules.md").read_bytes(), expected.encode())
        for name in ("AGENTS.md", "CLAUDE.md"):
            self.assertIn(expected.replace("\r\n", "\n").encode(), (self.root / name).read_bytes())
        self.command("doctor")

    def test_explicit_wizard_root_matches_bare_review_and_applies_only_there(self):
        target = self.root / "workspace 팀"
        target.mkdir()
        self.put("workspace 팀/AGENTS.md", "\ufeff# Local notes 팀\r\n")
        self.put("neighbor/CLAUDE.md", "Unrelated project.\n")
        self.put("README.md", "Parent repository.\n")
        before = snapshot(self.root)
        rule = "Record tested platforms."
        with Terminal(target, size=(12, 32)) as t:
            self.preview(t, rule)
            expected = t.output.replace(b"\r\n", b"\n").rstrip()
            self.assertEqual(snapshot(self.root), before)
            t.send("n\n")
            t.until("Cancelled. Nothing written.")
            t.exit()
        # Reopening from a parent shell or the project itself is the same
        # wizard, including the canonical Project line and all diff bytes.
        for cwd, args in [
            (self.root, ["wizard", "--root", target.name]),
            (self.root, ["wizard", "--root", str(target)]),
            (self.root, ["wizard", "--root", f"./{target.name}/."]),
            (target, ["wizard"]),
        ]:
            with self.subTest(args=args), Terminal(cwd, command=[BIN, *args], size=(12, 32)) as t:
                self.preview(t, rule)
                self.assertEqual(t.output.replace(b"\r\n", b"\n").rstrip(), expected)
                self.assertEqual(snapshot(self.root), before)
                t.send("\n")
                t.until("Cancelled. Nothing written.")
                t.exit()
            self.assertEqual(snapshot(self.root), before)
        # A separately applied bare wizard supplies the byte-for-byte result
        # oracle. The explicit root must still require its own consent.
        with tempfile.TemporaryDirectory() as temp:
            shadow = Path(temp).resolve() / "same inputs"
            shutil.copytree(target, shadow)
            with Terminal(shadow, size=(12, 32)) as t:
                self.preview(t, rule)
                t.send("y\n")
                t.until("Applied 5 file change(s).")
                t.exit()
            expected_project = snapshot(shadow)
        with Terminal(self.root, command=[BIN, "wizard", "--root", target.name],
                      size=(12, 32)) as t:
            self.preview(t, rule)
            self.assertEqual(t.output.replace(b"\r\n", b"\n").rstrip(), expected)
            self.assertEqual(snapshot(self.root), before)
            t.send("yes\n")
            t.until("Applied 5 file change(s).")
            t.exit()
        self.assertEqual(snapshot(target), expected_project)
        def outside(tree):
            return {p: v for p, v in tree.items() if p.parts[0] != target.name}
        self.assertEqual(outside(snapshot(self.root)), outside(before))
        self.assertFalse((self.root / ".skillstencil").exists())

    def test_explicit_wizard_one_terminal_and_piped_input_cannot_consent(self):
        self.put("project/AGENTS.md", "Keep local notes.\n")
        before = snapshot(self.root)
        command = [BIN, "wizard", "--root", "project"]
        ordinary = subprocess.run(command, input=b"Rule.\nyes\n", cwd=self.root,
                                  capture_output=True, timeout=5)
        self.assertEqual(ordinary.returncode, 2)
        self.assertEqual(ordinary.stdout, b"")
        self.assertIn(b"requires interactive terminals", ordinary.stderr)
        for stdin_tty in (True, False):
            with self.subTest(stdin_tty=stdin_tty):
                master, slave = pty.openpty()
                child = None
                try:
                    try:
                        child = subprocess.Popen(
                            command, cwd=self.root,
                            stdin=slave if stdin_tty else subprocess.PIPE,
                            stdout=subprocess.PIPE if stdin_tty else slave,
                            stderr=subprocess.PIPE,
                        )
                    finally:
                        os.close(slave)
                    out, err = child.communicate(None if stdin_tty else b"Rule.\nyes\n",
                                                 timeout=5)
                    self.assertEqual(child.returncode, 2)
                    self.assertIn(b"requires interactive terminals", err)
                    if stdin_tty:
                        self.assertEqual(out, b"")
                    # No rule prompt or confirmation was printed to the TTY.
                    ready = select.select([master], [], [], 1)[0]
                    if ready:
                        try:
                            data = os.read(master, 65536)
                        except OSError as exc:
                            if exc.errno != errno.EIO:
                                raise
                            data = b""
                        self.assertEqual(data, b"")
                    self.assertEqual(snapshot(self.root), before)
                finally:
                    if child is not None and child.poll() is None:
                        child.kill()
                        child.wait()
                    os.close(master)
        self.assertEqual(snapshot(self.root), before)

    def test_explicit_wizard_validates_target_before_showing_a_rule_prompt(self):
        (self.root / "project" / "nested").mkdir(parents=True)
        self.put("not-a-directory.txt", "Unrelated contents.\n")
        (self.root / "--apply").mkdir()
        before = snapshot(self.root)
        for spelling, explanation in [
            ("missing folder", "project path component"),
            ("not-a-directory.txt", "not a directory"),
            ("project/nested/..", "choose a direct project path without .."),
            ("--apply", "--root needs a directory"),
        ]:
            with self.subTest(spelling=spelling), Terminal(
                self.root, command=[BIN, "wizard", "--root", spelling]
            ) as t:
                t.until(explanation)
                self.assertNotIn(b"Rule (one line", t.output)
                self.assertNotIn(b"[y/N]", t.output)
                t.exit(2)
            self.assertEqual(snapshot(self.root), before)
        # The option-named project is allowed when its spelling is explicit.
        with Terminal(self.root, command=[BIN, "wizard", "--root", "./--apply"]) as t:
            self.preview(t, "Review the reports.")
            self.assertIn(b'--apply"', t.output)
            self.assertEqual(snapshot(self.root), before)
            t.send("\n")
            t.until("Cancelled. Nothing written.")
            t.exit()
        self.assertEqual(snapshot(self.root), before)

    def test_explicit_wizard_composes_with_blank_init_and_focused_diff(self):
        # --empty and --diff are literal root names for wizard, but flags
        # only for their respective noninteractive commands.
        for name in ("--empty", "--diff"):
            (self.root / name).mkdir()
        self.put("README.md", "Unrelated parent notes.\n")
        rule = "Review the exact test output."
        for name in ("--empty", "--diff"):
            with self.subTest(name=name):
                target = self.root / name
                init_root = "./--empty" if name == "--empty" else name
                sync_root = "./--diff" if name == "--diff" else name
                self.command("init", "--empty", "--root", init_root, "--apply")
                before = snapshot(self.root)
                with Terminal(target, size=(12, 32)) as t:
                    self.preview(t, rule)
                    expected = t.output.replace(b"\r\n", b"\n").split(b"[y/N]", 1)[0]
                    self.assertEqual(snapshot(self.root), before)
                    t.send("\n")
                    t.until("Cancelled. Nothing written.")
                    t.exit()
                with Terminal(self.root, command=[BIN, "wizard", "--root", name],
                              size=(12, 32)) as t:
                    self.preview(t, rule)
                    actual = t.output.replace(b"\r\n", b"\n").split(b"[y/N]", 1)[0]
                    self.assertEqual(actual, expected)
                    self.assertEqual(snapshot(self.root), before)
                    t.send("yes\n")
                    t.until("Applied 4 file change(s).")
                    t.exit()
                after = snapshot(self.root)
                def outside(tree):
                    return {p: v for p, v in tree.items() if p.parts[0] != name}
                self.assertEqual(outside(after), outside(before))
                self.assertIn(("- " + rule + "\n").encode(),
                              (target / ".skillstencil/rules.md").read_bytes())
                self.assertEqual((target / ".skillstencil/skills.tsv").read_bytes(),
                                 b"# id<TAB>description; only explicitly listed skills are rendered.\n")
                self.assertFalse((target / ".skillstencil/skills").exists())
                self.command("doctor", "--root", name)
                actual = self.command("sync", "--root", sync_root, "--diff", "AGENTS.md")
                self.assertEqual(actual, b"current  AGENTS.md\n"
                                 b"Focused preview: nothing written. Run skillstencil sync "
                                 b"(keep any --root argument) to review the full plan before using --apply.\n")
                self.assertEqual(snapshot(self.root), after)
        self.assertFalse((self.root / ".skillstencil").exists())

    def test_piped_input_does_not_launch_wizard(self):
        result = subprocess.run([BIN], input=b"Rule.\ny\n", cwd=self.root, capture_output=True)
        self.assertEqual(result.returncode, 0)
        self.assertIn(b"Usage:", result.stdout)
        self.assertNotIn(b"Rule (one line", result.stdout)
        self.assertFalse(snapshot(self.root))


if __name__ == "__main__":
    unittest.main(verbosity=2)
