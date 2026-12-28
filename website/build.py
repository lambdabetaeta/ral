# /// script
# requires-python = ">=3.12"
# dependencies = ["markdown-it-py==4.0.0", "tree-sitter==0.25.2", "tree-sitter-bash==0.25.1"]
# ///
"""Build the website into site/.  With --replay, run the transcripts in pages/ instead,
and write down what they print."""

import ctypes
import json
import re
import shutil
import subprocess
import sys
import tempfile
from collections.abc import Iterator
from html import escape
from itertools import groupby
from pathlib import Path
from textwrap import dedent
from typing import NamedTuple

import tree_sitter_bash
from markdown_it import MarkdownIt
from markdown_it.token import Token
from tree_sitter import Language, Parser, Query, QueryCursor

HERE = Path(__file__).parent
ROOT = HERE.parent
SITE = ROOT / "site"
SOURCE = "https://github.com/lambdabetaeta/ral"


class Page(NamedTuple):
    name: str | None  # in the navigation
    title: str
    description: str
    source: str
    contents: bool = False


PAGES = {
    "index.html": Page("ral", "ral, a typed shell",
        "ral is a typed shell that keeps data apart from commands.", "website/pages/index.md"),
    "exarch/index.html": Page("exarch", "exarch, a coding agent",
        "exarch is a coding agent whose only tool is the shell ral.", "website/pages/exarch.md"),
    "synod/index.html": Page("synod", "synod, an assistant for office work",
        "synod does office work in the folders you share, in a virtual machine.",
        "website/pages/synod.md"),
    "install.html": Page("Install", "Install ral, exarch and synod",
        "How to install ral, exarch and synod.", "website/pages/install.md", contents=True),
    "tutorial.html": Page("Tutorial", "ral: a tutorial",
        "ral from the first command to a complete script.", "docs/TUTORIAL.md", contents=True),
    "examples.html": Page("Examples", "Programs in ral and in bash",
        "Programs written twice, in ral and in bash, and how the bash goes wrong.",
        "website/pages/examples.md", contents=True),
    "spec.html": Page("Specification", "ral: language specification",
        "The reference for the ral language, its types, its machine and its hosts.",
        "docs/SPEC.md", contents=True),
    "rationale.html": Page("Rationale", "ral: design rationale",
        "Why ral has the shape that it has, and what each choice costs.",
        "docs/RATIONALE.md", contents=True),
    "plugins.html": Page("Plugins", "ral: writing plugins",
        "How to extend an interactive ral session.", "docs/PLUGINS.md", contents=True),
    "exarch/profiles.html": Page(None, "exarch: capability profiles",
        "What each of exarch's six profiles lets an agent do.", "exarch/PROFILES.md", contents=True),
}

EXAMPLES = {
    "Failure and answer confused": """in-sync leaked-secret count-matches find-empty-dirs
        ping-sweep wait-for-port timeout-run random-password""",
    "A failure that nobody hears of": "unchecked-publish flatten-dir retry-until check-gate",
    "Data that runs, or is read a second time":
        "histogram kv-to-json template-fill query-string json-get",
    "Text cut in the wrong place": """hello backup-rotate broken-symlinks csv-filter csv-sort
        join-csv disk-alert dir-diff find-duplicates find-large trim-lines word-freq
        mac-memory-reap""",
    "The wrong shape, accepted": """config-defaults json-validate json-pluck json-keys
        ndjson-filter pivot chatty-result""",
    "Files left half written": "half-built atomic-update dos2unix",
    "Work that outlives its purpose":
        "fail-fast race-mirrors scratch-build mock-command watch-builds",
    "More authority than the job needs": "fenced-build",
}


# ── Inks ─────────────────────────────────────────────────────────────────────

# The ink of each capture, by the longest prefix of its name.  Red, `runs`, is for what runs alone.
INKS = {
    "function.call": "runs", "keyword.control": "runs", "keyword.import": "runs", "operator.force": "runs",
    "keyword": "word", "keyword.control.conditional": "word",
    "string": "string", "number": "number", "boolean": "number", "constant": "number",
    "variable": "name", "variable.declaration": "bound", "variable.parameter": "bound",
    "constructor": "tag", "property": "field", "comment": "aside",
    "operator": "mark", "punctuation": "mark", "embedded": "",
}


class Grammar(NamedTuple):
    parser: Parser
    captures: Query


def grammar(language: Language, query: str) -> Grammar:
    return Grammar(Parser(language), Query(language, query))


def ral() -> Grammar:
    home = ROOT / "editors/tree-sitter-ral"
    with tempfile.TemporaryDirectory() as scratch:
        shutil.copy(home / "grammar.js", scratch)
        shutil.copy(home / "tree-sitter.json", scratch)
        for command in (["generate"], ["build", "--output", "ral.so"]):
            subprocess.run(["tree-sitter", *command], cwd=scratch, check=True)
        table = ctypes.CDLL(f"{scratch}/ral.so").tree_sitter_ral
    capsule = ctypes.pythonapi.PyCapsule_New
    table.restype, capsule.restype = ctypes.c_void_p, ctypes.py_object
    capsule.argtypes = ctypes.c_void_p, ctypes.c_char_p, ctypes.c_void_p
    return grammar(Language(capsule(table(), b"tree_sitter.Language", None)),
                   (home / "queries/highlights.scm").read_text())


RAL = ral()
BASH = grammar(Language(tree_sitter_bash.language()), (HERE / "bash.scm").read_text())


def ink_of(capture: str) -> str:
    while capture not in INKS:
        capture = capture.rpartition(".")[0]
    return INKS[capture]


def ink(source: str, language: Grammar) -> str:
    """The source in HTML: a smaller node is painted over a larger, a later pattern over an earlier."""
    text = source.encode()
    painted = [""] * len(text)
    matches = QueryCursor(language.captures).matches(language.parser.parse(text).root_node)
    strokes = [(node, pattern, name) for pattern, captures in matches
               for name, nodes in captures.items() for node in nodes]
    for node, _, name in sorted(strokes, key=lambda s: (s[0].start_byte - s[0].end_byte, s[1])):
        start, end = node.byte_range
        painted[start:end] = [ink_of(name)] * (end - start)
        if name == "operator.force":  # of `!{` and `$(` the first character is the sign
            painted[start + 1:end] = [INKS["punctuation"]] * (end - start - 1)
    html = ""
    for shade, run in groupby(range(len(text)), key=painted.__getitem__):
        at = list(run)
        words = escape(text[at[0]:at[-1] + 1].decode())
        html += f'<span class="{shade}">{words}</span>' if shade else words
    return html


# ── Markdown ─────────────────────────────────────────────────────────────────

NIGHT = {"red": "gold", "Red": "Gold", "black": "silver", "Black": "Silver"}
INK = re.compile(rf"\{{({'|'.join(NIGHT)})\}}")
SECTION = re.compile(r"§(\d+(?:\.\d+)?)")
SIGNATURES = re.compile(r"(?:[a-z][\w-]* +: .*\n)+")


# In an error that ral prints: its frame, and in it the fault, the marked span and what is said of it.
FAULT = re.compile(r"(?P<mark>^─+╯$|^ *╭─.*$|^ *\d* *│)|"
                   r"(?P<fault>^\[[A-Z]\d+\] Error: .*$|[─┬]{2,}$|╰─.*$)")


def transcript(text: str) -> str:
    """What was typed, inked as bash, and what was printed."""
    html = ""
    for line in text.splitlines():
        if line.startswith("$ "):
            html += f"<kbd>{ink(line[2:], BASH)}</kbd>\n"
        else:
            html += FAULT.sub(lambda m: f'<span class="{m.lastgroup}">{m[0]}</span>', escape(line)) + "\n"
    return html


class Document:
    """A Markdown text, its headings, and the names whose types it states."""

    def __init__(self, text: str, origin: str):
        self.origin = origin
        self.markdown = MarkdownIt("commonmark").enable("table")
        self.markdown.renderer.rules |= {
            "fence": self.fence, "code_block": self.code_block, "text": self.text,
            "link_open": self.link_open, "html_block": self.html_block,
            "table_open": lambda *_: '<div class="wide"><table>\n',
            "table_close": lambda *_: "</table></div>\n",
        }
        self.tokens = self.markdown.parse(text)
        heads = [i for i, token in enumerate(self.tokens) if token.type == "heading_open"]
        parts = any(self.tokens[i].tag == "h1" for i in heads[1:])
        self.names: set[str] = set()
        self.headings: dict[str, tuple[int, Token]] = {}
        for i in heads:
            opening, title, closing = self.tokens[i:i + 3]
            level = int(opening.tag[1]) + (parts and i != heads[0])
            opening.tag = closing.tag = f"h{level}"
            slug = plain = re.sub(r"[^\w\- ]", "", title.content.lower()).replace(" ", "-")
            repeat = 0
            while slug in self.headings:
                slug = f"{plain}-{(repeat := repeat + 1)}"
            opening.attrs["id"] = slug
            self.headings[slug] = level, title

    def title(self) -> str:
        return next(iter(self.headings.values()))[1].content

    def render(self, tokens: list[Token], up: str) -> str:
        """HTML of the tokens, on a page from which `up` leads to the site's root."""
        return self.markdown.renderer.render(tokens, self.markdown.options, {"up": up})

    def fence(self, tokens, i, options, env):
        """A program in a box; a transcript that follows it is the lower part of the same box."""
        kind, _, name = tokens[i].info.strip().partition(" ")
        body = tokens[i].content
        match kind:
            case "ral": html = ink(body, RAL)
            case "sh": html = ink(body, BASH)
            case "console": html = transcript(body)
            case _ if SIGNATURES.fullmatch(body): html = self.signatures(body)
            case _: html = escape(body)
        caption = f"<figcaption>{escape(name)}</figcaption>" if name else ""
        opening = f'<figure class="box {kind}">{caption}'
        fences = [0 <= j < len(tokens) and tokens[j].type == "fence" for j in (i - 1, i + 1)]
        if kind == "console" and fences[0]:
            opening = ""
        closing = "" if fences[1] and tokens[i + 1].info == "console" else "</figure>\n"
        return f'{opening}<pre class="{kind}"><code>{html}</code></pre>{closing}'

    def code_block(self, tokens, i, options, env):
        return f'<figure class="box ral"><pre><code>{ink(tokens[i].content, RAL)}</code></pre></figure>\n'

    def signatures(self, body: str) -> str:
        """Lines of `name : type`, with an anchor at the first statement of each name."""
        def line(m: re.Match) -> str:
            name, rest = m[1], escape(m[2])
            if name in self.names:
                return name + rest
            self.names.add(name)
            return f'<dfn id="name-{name}">{name}</dfn>{rest}'
        return re.sub(r"(?m)^([\w-]+)(.*)$", line, body)

    def text(self, tokens, i, options, env):
        """Text, with a link at each §, and each ink called what it is by day and by night."""
        def link(m: re.Match) -> str:
            if m[1] not in SECTIONS:
                sys.exit(f"{self.origin}: §{m[1]} is no section of docs/SPEC.md")
            return f'<a href="{env["up"]}spec.html#{SECTIONS[m[1]]}">{m[0]}</a>'
        text = SECTION.sub(link, escape(tokens[i].content))
        return INK.sub(lambda m: f'<span class="day">{m[1]}</span>'
                                 f'<span class="night">{NIGHT[m[1]]}</span>', text)

    def link_open(self, tokens, i, options, env):
        target = re.sub(r"^(\w+)\.md\b", lambda m: m[1].lower() + ".html", tokens[i].attrs["href"])
        return f'<a href="{escape(target)}">'

    def html_block(self, tokens, i, options, env):
        return "" if tokens[i].content.startswith("<!--") else tokens[i].content


SPEC = Document((ROOT / "docs/SPEC.md").read_text(), "docs/SPEC.md")
SECTIONS = {number[1]: slug for slug, (_, title) in SPEC.headings.items()
            if (number := re.match(r"(\d+(?:\.\d+)?)\.? ", title.content))}


# ── Signs ────────────────────────────────────────────────────────────────────

# Each block character of the eagle as a path, in a cell one wide and two high.
CELLS = {
    "█": "h1v2h-1z", "▐": "m.5 0h.5v2h-.5z", "▌": "h.5v2h-.5z", "▝": "m.5 0h.5v1h-.5z", "▘": "h.5v1h-.5z",
    "▆": "m0 .5h1v1.5h-1z", "▔": "h1v.25h-1z", "◢": "m0 2 1-2v2z", "◣": "l1 2h-1z", "╳": "l1 2m0-2-1 2",
}


def eagle() -> str:
    """The eagle that exarch prints when it starts."""
    rows = dedent((ROOT / "exarch/data/eagle.txt").read_text()).splitlines()
    cells = [(cell, f"M{x} {2 * y}{CELLS[cell]}") for y, row in enumerate(rows)
             for x, cell in enumerate(row) if cell != " "]
    body = "".join(path for cell, path in cells if cell != "╳")
    heart = "".join(path for cell, path in cells if cell == "╳")
    return (f'<svg viewBox="0 0 {max(map(len, rows))} {2 * len(rows)}">'
            f'<path class="runs" d="{body}"/><path class="line" d="{heart}"/></svg>')


def sign(name: str) -> str:
    """The sign that stands over a program's name."""
    match name:
        case "ral": label, drawing = "Run this block", '<span class="runs">!</span>{}'
        case "exarch": label, drawing = "An eagle with two heads", eagle()
        case "synod": label, drawing = "Eight seats round a table", (HERE / "synod.svg").read_text()
        case _: sys.exit(f"{name} has no sign")
    return f'<div class="sign {name}" role="img" aria-label="{label}">{drawing}</div>\n'


# ── Pages ────────────────────────────────────────────────────────────────────

def blocks(tokens: list[Token]) -> Iterator[list[Token]]:
    """The tokens, one list for each outermost block."""
    start = depth = 0
    for i, token in enumerate(tokens):
        depth += token.nesting
        if depth == 0:
            yield tokens[start:i + 1]
            start = i + 1


def facing(document: Document, up: str) -> str:
    """Sections in which the programs stand beside what is said of them."""
    sections: list[list[list[Token]]] = []
    for block in blocks(document.tokens):
        if block[0].type == "heading_open":
            sections.append([])
        sections[-1].append(block)
    html = ""
    for section in sections:
        html += "<section>\n"
        for shown, run in groupby(section, key=lambda block: block[0].type == "fence"):
            body = document.render([token for block in run for token in block], up)
            html += f'<div class="{"shown" if shown else "said"}">\n{body}</div>\n'
        html += "</section>\n"
    return f'<main id="main">\n{sign(document.title())}{html}</main>'


def outline(headings: list[tuple[str, int, str]]) -> str:
    """Nested lists of links to headings, each given as id, level and HTML."""
    if not headings:
        return ""
    starts = [i for i, (_, level, _) in enumerate(headings) if level <= headings[0][1]]
    items = ""
    for start, end in zip(starts, [*starts[1:], len(headings)]):
        slug, _, title = headings[start]
        items += f'<li><a href="#{slug}">{title}</a>{outline(headings[start + 1:end])}</li>\n'
    return f"<ol>\n{items}</ol>\n"


def reference(document: Document, up: str) -> str:
    """The whole document beside its contents."""
    body = document.render(document.tokens, up)
    headings = [(slug, level, re.sub(r"^[\d.]+", r"<b>\g<0></b>", document.render(title.children, up)))
                for slug, (level, title) in document.headings.items()]
    names = "".join(f'<li><a href="#name-{name}"><code>{name}</code></a></li>\n'
                    for name in sorted(document.names))
    find = "Find a section or a name" if names else "Find a section"
    index = f"<h2>Names</h2>\n<ul>\n{names}</ul>\n" if names else ""
    return f"""<div class="reference">
<details class="contents" open>
<summary>Contents</summary>
<nav aria-label="Contents">
<input type="search" hidden placeholder="{find}  ( / )" aria-label="{find}" autocomplete="off" spellcheck="false">
{outline(headings[1:])}{index}</nav>
</details>
<main id="main">
{body}</main>
</div>
<script src="{up}contents.js"></script>"""


def page(address: str, up: str, main: str) -> str:
    title, description = PAGES[address].title, PAGES[address].description

    def link(target: str, name: str) -> str:
        here = ' aria-current="page"' if target == address else ""
        return f'<a href="{up}{target}"{here}>{name}</a>'

    listed = [link(target, entry.name) for target, entry in PAGES.items() if entry.name]
    return f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title>
<meta name="description" content="{description}">
<link rel="icon" href="{up}icon.svg">
<link rel="stylesheet" href="{up}style.css">
</head>
<body>
<a class="skip" href="#main">Skip to the text</a>
<header>
<nav aria-label="Site"><span>{" ".join(listed[:3])}</span> <span>{" ".join(listed[3:])}
{link("wiki/index.html", "Wiki")} <a href="{SOURCE}">Source</a></span></nav>
</header>
{main}
<footer>
<figure class="funder">
{(HERE / "aria.svg").read_text()}<figcaption>Funded by the Advanced Research + Invention Agency (ARIA).</figcaption>
</figure>
<p>ral, exarch and synod are free software, under the MIT or the Apache 2.0 licence, <a href="{SOURCE}/blob/main/NOTICE">but for some parts</a> that are under Apache 2.0 alone.</p>
<p>The text is set in <a href="{up}fonts/OFL-GFS-Neohellenic.txt">GFS Neohellenic</a>, by the Greek Font Society, and the programs in <a href="{up}fonts/OFL-Iosevka.txt">Iosevka</a>, by Renzhi Li.</p>
</footer>
</body>
</html>
"""


def commented(path: Path) -> tuple[str, str]:
    """The comment at the head of a script, and the script without it."""
    head = re.match(r"#!.*\n((?:#.*\n)+)\n*", text := path.read_text())
    if not head:
        sys.exit(f"{path}: no comment under the #! line")
    return " ".join(line.lstrip("# ") for line in head[1].splitlines()), text[head.end():]


def examples(text: str) -> str:
    """The text, with every example after it."""
    grouped = [name for names in EXAMPLES.values() for name in names.split()]
    if strays := {path.name for path in (ROOT / "examples").iterdir()} ^ set(grouped):
        sys.exit(f"EXAMPLES in {__file__} and the folder examples/ differ on: {', '.join(strays)}")
    for group, names in EXAMPLES.items():
        text += f"\n## {group}\n"
        for name in names.split():
            purpose, bash = commented(ROOT / f"examples/{name}/{name}.sh")
            pitfall, ral = commented(ROOT / f"examples/{name}/{name}.ral")
            pitfall = pitfall.removeprefix("Footgun: ")
            text += f"""
### {name}

**{purpose}** {pitfall[0].upper()}{pitfall[1:]}

<div class="pair">

```ral {name}.ral
{ral}```

```sh {name}.sh
{bash}```

</div>
"""
    return text


def install(text: str) -> str:
    """The text, with a table of each program's release files."""
    for name, files in json.loads((HERE / "downloads.json").read_text()).items():
        rows = "".join(f"| {system} | " + ", ".join(
            f"[{file}]({SOURCE}/releases/latest/download/{file})" for file in names) + " |\n"
            for system, names in files.items())
        text = text.replace(f"<!-- {name} -->", f"| System | File |\n| --- | --- |\n{rows}")
    return text


def build() -> None:
    completed = {"examples.html": examples, "install.html": install}
    for address, entry in PAGES.items():
        text = (ROOT / entry.source).read_text()
        document = Document(completed[address](text) if address in completed else text, entry.source)
        lay_out = reference if entry.contents else facing
        up = "../" * address.count("/")
        target = SITE / address
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(page(address, up, lay_out(document, up)))
    for name in ("style.css", "contents.js", "icon.svg"):
        shutil.copy(HERE / name, SITE)
    shutil.copytree(HERE / "fonts", SITE / "fonts", dirs_exist_ok=True,
                    ignore=shutil.ignore_patterns("*.py"))


# ── Transcripts ──────────────────────────────────────────────────────────────

def replay(text: str) -> str:
    """The text, with what its transcripts print when they run now, in /tmp/ral."""
    stage = Path("/tmp/ral")
    shutil.copytree(HERE / "demo", stage)
    lines = text.splitlines(keepends=True)
    out, at = [], 0
    try:
        for token in MarkdownIt().parse(text):
            kind, _, name = token.info.partition(" ")
            if token.type == "fence" and name:
                (stage / name).write_text(token.content)
            elif token.type == "fence" and kind == "console":
                start, end = token.map
                out += lines[at:start + 1]
                for line in token.content.splitlines():
                    if line.startswith("$ "):
                        run = subprocess.run(["sh", "-c", line[2:]], cwd=stage, text=True,
                                             stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
                        out += f"{line}\n", re.sub(r"(?m) +$", "", run.stdout)
                at = end - 1
    finally:
        shutil.rmtree(stage)
    return "".join(out + lines[at:])


if __name__ == "__main__":
    if sys.argv[1:] == ["--replay"]:
        for path in (HERE / "pages").glob("*.md"):
            path.write_text(replay(path.read_text()))
    else:
        build()
