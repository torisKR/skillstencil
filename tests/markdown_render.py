"""Renderer acceptance: python3 tests/markdown_render.py path/to/skillstencil.

Requires Pandoc on PATH. The Rust executable retains no renderer dependency.
Exercise the real terminal and inspect CommonMark/GFM HTML, not merely the
presence of rule bytes in the generated files.
"""
from html.parser import HTMLParser
from pathlib import Path
import subprocess
import tempfile
import unittest

from wizard_pty import BIN, Terminal, snapshot

RULE = "Record the smallest reproducible case."
FORMATS = ("commonmark", "gfm")
TARGETS = ("AGENTS.md", "CLAUDE.md")

RAW_ROOT_FIXTURES = (
    ("pre", "\ufeff<PrE>\r\nPrivate example.\r\n", "</pRe>\r\n", 1,
     "Example: `<style>` is literal.\n"),
    ("script", '# Notes\n\n   <ScRiPt type="text/plain">\nPrivate example.\n', "</sCrIpT>\n", 3,
     "Title\n===\n2. Item\n   ~~~text\n   <textarea>\n   Child literal.\n"),
    ("style", '# Notes\n<style media="screen">\n.example { color: blue; }\n', "</STYLE>\n", 2,
     '- Item\n  <script type="text/plain">\n  Closed child.\n  </script>\n'),
    ("textarea", '\ufeff# 팀\r\n\r\n  <TEXTAREA rows="2">\r\nPrivate example.\r\n', "</textarea>\r\n", 3,
     "# Examples\n```md\n<pre>\nLiteral example.\n```\n"),
)


class ListText(HTMLParser):
    """Collect ordinary list-item text; neither HTML comments nor code count."""

    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.items = 0
        self.literal = 0
        self.text = []

    def handle_starttag(self, tag, attrs):
        if tag == "li":
            self.items += 1
        elif tag in ("code", "pre", "script", "style", "textarea"):
            self.literal += 1

    def handle_endtag(self, tag):
        if tag == "li":
            self.items -= 1
        elif tag in ("code", "pre", "script", "style", "textarea"):
            self.literal -= 1

    def handle_data(self, data):
        if self.items > 0 and self.literal == 0:
            self.text.append(data)


def rendered_rule_count(html):
    parser = ListText()
    parser.feed(html)
    parser.close()
    return sum(data.count(RULE) for data in parser.text)


class MarkdownRender(unittest.TestCase):
    def put(self, path, text):
        path = self.root / path
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(text.encode("utf-8"))

    def command(self, *args):
        result = subprocess.run(
            [BIN, *args], cwd=self.root, capture_output=True, timeout=10
        )
        self.assertEqual(result.returncode, 0, result.stderr)

    def assert_rule_rendered(self):
        self.assertIn(RULE.encode(), (self.root / ".skillstencil/rules.md").read_bytes())
        for path in TARGETS:
            for fmt in FORMATS:
                with self.subTest(path=path, format=fmt):
                    data = (self.root / path).read_bytes()
                    self.assertIn(RULE.encode(), data)
                    result = subprocess.run(
                        ["pandoc", "--from", fmt, "--to", "html5", "--wrap=none"],
                        input=data, capture_output=True, timeout=10, check=True,
                    )
                    html = result.stdout.decode("utf-8")
                    self.assertEqual(rendered_rule_count(html), 1, html)

    def test_renderer_oracle_rejects_hidden_text_and_code(self):
        # Sanity-check this independent oracle; raw byte presence is not enough.
        self.assertEqual(rendered_rule_count(f"<ul><li>{RULE}</li></ul>"), 1)
        self.assertEqual(rendered_rule_count(f"<!-- <ul><li>{RULE}</li></ul> -->"), 0)
        self.assertEqual(rendered_rule_count(f"<pre><code>- {RULE}</code></pre>"), 0)
        self.assertEqual(rendered_rule_count(f"<ul><li><code>{RULE}</code></li></ul>"), 0)
        for tag in ("pre", "script", "style", "textarea"):
            self.assertEqual(rendered_rule_count(f"<{tag}><ul><li>{RULE}</li></ul></{tag}>"), 0)

    def test_trailing_whitespace_preview_explains_real_markdown_break_changes(self):
        for whitespace in ("  ", "\t"):
            with self.subTest(whitespace=whitespace), tempfile.TemporaryDirectory() as tmp:
                self.root = Path(tmp).resolve()
                self.put(".skillstencil/rules.md", f"Run tests.{whitespace}\nRecord results.\n")
                self.put(".skillstencil/skills.tsv", "# Empty catalog.\n")
                self.command("sync", "--apply")

                def assert_break(expected):
                    for path in TARGETS:
                        for fmt in FORMATS:
                            html = subprocess.run(
                                ["pandoc", "--from", fmt, "--to", "html5", "--wrap=none"],
                                input=(self.root / path).read_bytes(), capture_output=True,
                                timeout=10, check=True,
                            ).stdout.decode("utf-8")
                            self.assertEqual("<br" in html, expected, (fmt, path, html))

                assert_break(True)
                self.put(".skillstencil/rules.md", "Run tests.\nRecord results.\n")
                before = snapshot(self.root)
                note = b"  (trailing spaces: 2)" if whitespace == "  " else b"  (trailing tabs: 1)"
                with Terminal(self.root) as t:
                    t.until("Rule (one line")
                    t.send("\n")
                    t.until("[y/N]")
                    self.assertEqual(t.output.count(note), 2)
                    self.assertEqual(snapshot(self.root), before)
                    assert_break(True)
                    t.send("y\n")
                    t.until("Applied 2 file change(s)")
                    t.exit()
                assert_break(False)
                self.command("doctor")

    def test_existing_root_rule_after_numbered_prose_is_not_duplicated(self):
        for prefix in (
            "Intro prose.\n2. Not a list.\n   - ",
            "Intro prose.\n2. Not a list.\n\n   - ",
            "Intro prose.\n2) Not a list.\n   * ",
            "# Project rules\nIntro prose.\n2. Not a list.\n   - ",
            "# Project rules\n- Existing rule.\n\nIntro prose.\n2. Not a list.\n   - ",
        ):
            with self.subTest(prefix=prefix), tempfile.TemporaryDirectory() as sub:
                self.root = Path(sub).resolve()
                self.put(".skillstencil/rules.md", prefix + RULE + "\n")
                self.put(".skillstencil/skills.tsv", "# Empty catalog.\n")
                self.command("sync", "--apply")
                self.assert_rule_rendered()
                before = snapshot(self.root)
                with Terminal(self.root) as t:
                    t.until("Rule (one line")
                    t.send(RULE + "\n")
                    t.until("Already up to date. Nothing written.")
                    t.exit()
                self.assertEqual(snapshot(self.root), before)
                self.assert_rule_rendered()

    def test_accepted_wizard_rule_is_rendered_in_each_target(self):
        for label, source in (
            ("plain", "# Team\n- Existing rule.\n"),
            ("closed-root-comment", "# Team\n<!-- private note\n-->\n"),
            ("closed-list-comment", "- Existing rule.\n  <!-- editor note -->\n"),
            ("closed-loose-list-comment", "- Existing rule.\n\n  <!-- editor note -->\n"),
            ("literal-loose-list-child", "- Existing rule.\n\n      <!-- literal code\n"),
            ("non-interrupting-ordered-marker", "Intro prose.\n2. Not a list.\n\n    <!-- literal code\n"),
            ("closed-fence", "# Examples\n```md\n- Example.\n```\n"),
            ("bom-crlf", "\ufeff# 팀\r\n- 이전 규칙.\r\n"),
        ):
            with self.subTest(case=label), tempfile.TemporaryDirectory() as sub:
                self.root = Path(sub).resolve()
                self.put(".skillstencil/rules.md", source)
                self.put(".skillstencil/skills.tsv", "# Empty catalog.\n")
                self.put("AGENTS.md", "# Handwritten notes\n<!-- closed note -->\n")
                self.put("CLAUDE.md", "# Team example\n```md\n- Example.\n```\n")
                self.command("sync", "--apply")
                before = snapshot(self.root)
                with Terminal(self.root) as t:
                    t.until("Rule (one line")
                    t.send(RULE + "\n")
                    t.until("[y/N]")
                    self.assertEqual(snapshot(self.root), before)
                    t.send("yes\n")
                    t.until("Applied 3 file change(s)")
                    t.exit()
                self.assert_rule_rendered()
                self.command("doctor")

    def test_unsafe_append_has_no_consent_prompt_or_writes(self):
        for label, source in (
            ("root-fence", "# Notes\n```md\n- Example.\n"),
            ("root-comment", "<!-- editor note\n"),
            ("list-comment", "- Existing rule.\n  <!-- editor note\n"),
        ):
            with self.subTest(case=label), tempfile.TemporaryDirectory() as sub:
                self.root = Path(sub).resolve()
                self.put(".skillstencil/rules.md", source)
                self.put(".skillstencil/skills.tsv", "# Empty catalog.\n")
                self.command("sync", "--apply")
                before = snapshot(self.root)
                with Terminal(self.root) as t:
                    t.until("Rule (one line")
                    t.send(RULE + "\n")
                    t.until("Nothing written.")
                    t.exit(2)
                    self.assertNotIn(b"[y/N]", t.output)
                self.assertEqual(snapshot(self.root), before)

    def test_loose_comment_rejection_and_manual_recovery_render(self):
        # A blank line creates a loose list; a subsequent raw HTML comment
        # may continue to hide HTML after Markdown has already left the list.
        for label, source in (
            ("unordered-gap", "# Notes\n- Existing task.\n\n  <!-- editor note"),
            ("ordered-after-heading", "# Notes\n2. Existing task.\n\n    <!-- editor note"),
            ("ordered-after-paragraph", "Intro prose.\n1. Existing task.\n\n    <!-- editor note"),
            ("bom-crlf-multiple-gaps", "\ufeff# 팀\r\n+ 기존 규칙.\r\n \t\r\n\r\n     <!-- editor note\r\n\r\n"),
            ("long-ordered-gap", "123456789) Existing task.\n\n           <!-- editor note"),
        ):
            with self.subTest(case=label), tempfile.TemporaryDirectory() as sub:
                self.root = Path(sub).resolve()
                self.put(".skillstencil/rules.md", source)
                self.put(".skillstencil/skills.tsv", "# Empty catalog.\n")
                self.command("sync", "--apply")
                before = snapshot(self.root)
                with Terminal(self.root) as t:
                    t.until("Rule (one line")
                    t.send(RULE + "\n")
                    t.until("close the nested HTML comment")
                    t.exit(2)
                    self.assertNotIn(b"[y/N]", t.output)
                self.assertEqual(snapshot(self.root), before)

                # The user, not the CLI, closes their handwritten note.
                self.put(".skillstencil/rules.md", source.replace("<!-- editor note", "<!-- editor note -->"))
                before = snapshot(self.root)
                with Terminal(self.root) as t:
                    t.until("Rule (one line")
                    t.send(RULE + "\n")
                    t.until("[y/N]")
                    self.assertEqual(snapshot(self.root), before)
                    t.send("yes\n")
                    t.until("Applied 3 file change(s)")
                    t.exit()
                self.assert_rule_rendered()
                self.command("doctor")

    def test_handwritten_root_fence_rejection_and_manual_recovery_render(self):
        # A destination fence is different from a fence in the canonical
        # rules file: it can swallow an otherwise valid managed block.
        for name, original, closing, sibling, existing in (
            ("AGENTS.md", "\ufeff```md\r\nPrivate example.\r\n", "```\r\n",
             "Title\n===\n2. Item\n   ~~~text\n   Child example.\n", False),
            ("CLAUDE.md", "Paragraph.\n2. Not a list.\n   ~~~~text\nPrivate example.\n   ~~~\n",
             "~~~~\n", "- Item\n  ```md\n  Child example.\n", True),
        ):
            with self.subTest(target=name, existing=existing), tempfile.TemporaryDirectory() as sub:
                self.root = Path(sub).resolve()
                other = next(path for path in TARGETS if path != name)
                fixed = original + closing
                self.put(".skillstencil/rules.md", "# Team\n- Existing rule.\n")
                self.put(".skillstencil/skills.tsv", "# Empty catalog.\n")
                self.put(other, sibling)
                self.put(name, fixed)
                managed = b""
                if existing:
                    self.command("sync", "--apply")
                    installed = (self.root / name).read_bytes()
                    self.assertTrue(installed.startswith(fixed.encode()))
                    managed = installed[len(fixed.encode()):]
                # Remove the handwritten closer, retaining any valid stamp.
                (self.root / name).write_bytes(original.encode() + managed)
                before = snapshot(self.root)
                for args in (("doctor",), ("sync",), ("sync", "--apply")):
                    result = subprocess.run([BIN, *args], cwd=self.root,
                                            capture_output=True, timeout=10)
                    self.assertEqual(result.returncode, 2, result.stderr)
                    self.assertIn(f"{name}: close the handwritten Markdown code fence".encode(),
                                  result.stderr)
                    self.assertEqual(snapshot(self.root), before)
                with Terminal(self.root) as t:
                    t.until("Rule (one line")
                    t.send(RULE + "\n")
                    t.until("close the handwritten Markdown code fence")
                    t.exit(2)
                    self.assertNotIn(b"[y/N]", t.output)
                    self.assertNotIn(b"Preview:", t.output)
                self.assertEqual(snapshot(self.root), before)

                # Only the owner closes the root fence. Unclosed child fences
                # in the sibling are valid and must not be rejected.
                (self.root / name).write_bytes(fixed.encode() + managed)
                self.command("sync", "--apply")
                before = snapshot(self.root)
                with Terminal(self.root) as t:
                    t.until("Rule (one line")
                    t.send(RULE + "\n")
                    t.until("[y/N]")
                    self.assertEqual(snapshot(self.root), before)
                    t.send("yes\n")
                    t.until("Applied 3 file change(s)")
                    t.exit()
                self.assertTrue((self.root / name).read_bytes().startswith(fixed.encode()))
                self.assertTrue((self.root / other).read_bytes().startswith(sibling.encode()))
                self.assert_rule_rendered()
                self.command("doctor")


    def test_handwritten_root_html_rejection_and_manual_recovery_render(self):
        # Literal root type-1 openers with no matching closer in the handwritten
        # prefix can hide an otherwise valid stamped managed list. Do not claim
        # this narrow guard handles arbitrary nested/inline HTML.
        for i, (tag, original, closing, line, sibling) in enumerate(RAW_ROOT_FIXTURES):
            for existing in (False, True):
                name = TARGETS[(i + int(existing)) % len(TARGETS)]
                with self.subTest(tag=tag, target=name, existing=existing), tempfile.TemporaryDirectory() as sub:
                    self.root = Path(sub).resolve()
                    other = next(path for path in TARGETS if path != name)
                    fixed = original + closing
                    self.put(".skillstencil/rules.md", "# Team\n- Existing rule.\n")
                    self.put(".skillstencil/skills.tsv", "# Empty catalog.\n")
                    self.put(other, sibling)
                    self.put(name, fixed)
                    managed = b""
                    if existing:
                        self.command("sync", "--apply")
                        installed = (self.root / name).read_bytes()
                        self.assertTrue(installed.startswith(fixed.encode()))
                        managed = installed[len(fixed.encode()):]
                    # In refresh, the closer is deliberately after the valid
                    # managed block; it does not close the handwritten prefix.
                    misplaced = original.encode() + managed + (closing.encode() if existing else b"")
                    (self.root / name).write_bytes(misplaced)
                    before = snapshot(self.root)
                    error = f"{name}: close the handwritten HTML block opened at line {line} with </{tag}>"
                    for args in (("doctor",), ("sync",), ("sync", "--apply")):
                        result = subprocess.run([BIN, *args], cwd=self.root,
                                                capture_output=True, timeout=10)
                        self.assertEqual(result.returncode, 2, result.stderr)
                        self.assertIn(error.encode(), result.stderr)
                        self.assertEqual(snapshot(self.root), before)
                    with Terminal(self.root) as t:
                        t.until("Rule (one line")
                        t.send(RULE + "\n")
                        t.until(error)
                        t.exit(2)
                        self.assertNotIn(b"[y/N]", t.output)
                        self.assertNotIn(b"Preview:", t.output)
                        self.assertNotIn(b"Review first", t.output)
                        self.assertNotIn(b"Private example.", t.output)
                    self.assertEqual(snapshot(self.root), before)
                    # Only the user moves/adds the matching closer. The other
                    # target has a valid inline, fenced or shallow child sample.
                    (self.root / name).write_bytes(fixed.encode() + managed)
                    self.command("sync", "--apply")
                    before = snapshot(self.root)
                    with Terminal(self.root) as t:
                        t.until("Rule (one line")
                        t.send(RULE + "\n")
                        t.until("[y/N]")
                        self.assertEqual(snapshot(self.root), before)
                        t.send("yes\n")
                        t.until("Applied 3 file change(s)")
                        t.exit()
                    self.assertTrue((self.root / name).read_bytes().startswith(fixed.encode()))
                    self.assertTrue((self.root / other).read_bytes().startswith(sibling.encode()))
                    self.assert_rule_rendered()
                    self.command("doctor")

    def test_existing_source_raw_html_append_guard_is_unchanged(self):
        # Explicit sync of manually authored source is not the new guard's
        # scope. The existing wizard must still refuse appending to raw source.
        for tag, source, _, _, _ in RAW_ROOT_FIXTURES:
            with self.subTest(tag=tag), tempfile.TemporaryDirectory() as sub:
                self.root = Path(sub).resolve()
                self.put(".skillstencil/rules.md", source)
                self.put(".skillstencil/skills.tsv", "# Empty catalog.\n")
                self.command("sync", "--apply")
                before = snapshot(self.root)
                with Terminal(self.root) as t:
                    t.until("Rule (one line")
                    t.send(RULE + "\n")
                    t.until(f".skillstencil/rules.md: close the HTML block with </{tag}> before adding a rule.")
                    t.exit(2)
                    self.assertNotIn(b"[y/N]", t.output)
                    self.assertNotIn(b"Preview:", t.output)
                self.assertEqual(snapshot(self.root), before)


if __name__ == "__main__":
    unittest.main(verbosity=2)
