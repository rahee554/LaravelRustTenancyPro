#!/usr/bin/env python3
"""Build the TenancyPro website from site/ into _site/.

    bash scripts/build-pages.sh          build _site/ and check every link (the usual way)
    python site/build.py --roadmap       print the roadmap as Markdown, for docs/ROADMAP.md

What is in this folder:
    pages/        one file per page. pages/databases.md becomes /databases/index.html
    assets/       the stylesheet, the script and the font
    status.json   what is achieved, in progress and planned, and the test runs

Python standard library only. The same input always gives the same files. Nothing generated is
committed. The pages use relative links, so they work at a domain, in a project folder such as
/repository/, and opened from disk.

To add a page: write pages/NAME.md, add NAME to NAV below, and build.

A page starts with "title:" and "description:" lines. After that it is a small part of Markdown:
    ## Heading {#id}          > lead paragraph          - list, 1. list, | table |
    ```rust src/main.rs       a code block, with a caption after the language
    Term :: meaning           a definition list
    :::note  ..  :::          a boxed note, :::cmd for one command
    [text](/databases/#pools) a link to a page of this site, always from the root
    [text](repo:docs/X.md)    a link to a file of the repository on GitHub
    {count:Name}              before a table: count its verdict column for {{counts}}
    a line starting with <    HTML, up to the next empty line
    @@code FILE START         the code block of a Markdown file that starts with START

Filled in from status.json:
    {{state:ID}}  {{features:STATE}}  {{names:STATE}}  {{tally}}  {{runs}}  {{runs:FIRST}}  {{updated}}  {{counts}}
"""
import html
import json
import os
import posixpath
import re
import shutil
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
esc = html.escape

# The page list, in reading order. The key is the file in pages/ without .md, and the address.
NAV = [
    ("Start", [("guide", "Overview"), ("getting-started", "Getting started"),
               ("guide/existing-app", "Existing application")]),
    ("Build", [("guide/requests", "Requests and routes"), ("guide/modules", "Modules and migrations"),
               ("guide/module-file", "Kinds of tenant"),
               ("guide/resources", "Jobs, cache, files, mail")]),
    ("Run", [("databases", "Databases"), ("operations", "Operations"), ("backup", "Backup and restore"),
             ("security", "Security"), ("test-page", "Test page"), ("admin-console", "Admin console")]),
    ("Look up", [("commands", "Commands"), ("configuration", "Settings"), ("troubleshooting", "Troubleshooting")]),
    ("Project", [("roadmap", "Status and roadmap"), ("comparison", "Comparison"), ("changelog", "Changes and decisions")]),
]
ORDER = [key for _, group in NAV for key, _ in group]
HOME, LOST = "", "404"

# Addresses of the site before it had its own folder. They become small pages that lead to the new place.
OLD = {
    "docs/index.html": ("", {}),
    "docs/site/index.html": ("guide/", {
        "overview": "guide/#overview", "installation": "getting-started/", "configuration": "configuration/",
        "quick-start": "getting-started/#first-tenant", "model": "guide/#model", "resolution": "guide/requests/",
        "isolation": "guide/#isolation", "modules": "guide/modules/", "commands": "commands/",
        "troubleshooting": "troubleshooting/", "security": "security/", "roadmap": "roadmap/",
        "contributing": "guide/#contributing", "ai": "guide/#ai", "faq": "guide/#faq"}),
    "docs/comparison.html": ("comparison/", {
        "counts": "comparison/#counts", "stronger": "comparison/#ours", "adapt": "comparison/#theirs",
        "functions": "comparison/#features", "commands": "comparison/#commands", "caveats": "comparison/#checked"}),
    "docs/roadmap.html": ("roadmap/", {
        "done": "roadmap/#achieved", "next": "roadmap/#planned", "gaps": "roadmap/#planned", "stats": "roadmap/#runs"}),
}

STATES = [("achieved", "Achieved"), ("in-progress", "In progress"), ("planned", "Planned")]
WORD = dict(STATES)
VERDICTS = [("Both", "Both have it"), ("Theirs", "Theirs goes further"), ("Ours", "Ours goes further"),
            ("Partly", "Ours covers part of it"), ("None", "Not comparable")]
SOCIAL_IMAGE = "assets/brand-kit/png/logos/logo-dark-background-1120w.png"


def stop(message):
    sys.exit("site/build.py: " + message)


def cargo(key):
    found = re.search(r'^%s\s*=\s*"([^"]+)"' % key, (ROOT / "Cargo.toml").read_text(encoding="utf-8"), re.M)
    return found.group(1) if found else stop("Cargo.toml has no " + key)


REPO = cargo("repository").rstrip("/")
BLOB = REPO + "/blob/main/"


def site_url():
    """The address of the published site. SITE_URL overrides the one made from Cargo.toml."""
    owner, name = REPO.split("/")[-2:]
    return os.environ.get("SITE_URL", "https://%s.github.io/%s/" % (owner.lower(), name)).rstrip("/") + "/"


# ---- status.json -------------------------------------------------------------------------------

def load_status():
    data = json.loads((HERE / "status.json").read_text(encoding="utf-8"))
    seen = set()
    for f in data["features"]:
        if f["id"] in seen:
            stop("status.json: two features have the id " + f["id"])
        seen.add(f["id"])
        if f["state"] not in WORD:
            stop("status.json: %s has the unknown state %r" % (f["id"], f["state"]))
        if f["state"] == "achieved" and not f["proof"]:
            stop("status.json: %s is achieved but has no proof" % f["id"])
    for date in [data["updated"]] + [r["date"] for r in data["runs"]]:
        if not re.fullmatch(r"\d{4}-\d\d-\d\d", date):
            stop("status.json: %r is not a date" % date)
    if data["version"] != cargo("version"):
        stop("status.json: version differs from Cargo.toml")
    return data


STATUS = load_status()


def day(date):
    months = "January February March April May June July August September October November December".split()
    y, m, d = date.split("-")
    return '<time datetime="%s">%d %s %s</time>' % (date, int(d), months[int(m) - 1], y)


def chip(state):
    disk = "M1.5 4.6C1.5 3 5.6 1.7 10.5 1.7s9 1.3 9 2.9v5.6c0 1.6-4.1 2.9-9 2.9s-9-1.3-9-2.9z"
    return ('<span class="state %s"><svg viewBox="0 0 21 14.8" aria-hidden="true"><path class="d" d="%s"/></svg>%s</span>'
            % (state, disk, WORD[state]))


def of_state(state):
    return [f for f in STATUS["features"] if f["state"] == state]


def areas(features):
    out = {}
    for f in features:
        out.setdefault(f["area"], []).append(f)
    return out.items()


def name_of(f):
    return '<a href="%s">%s</a>' % (f["page"], esc(f["name"])) if f["page"] else esc(f["name"])


def fill_state(key, _):
    f = next((f for f in STATUS["features"] if f["id"] == key), None) or stop("no feature %r in status.json" % key)
    say = {
        "achieved": "Shown by: " + f["proof"],
        "in-progress": "Not finished. " + f["proof"],
        "planned": f["what"] + " It is not in the code yet.",
    }[f["state"]]
    return '<p class="note">%s <strong>%s.</strong> %s</p>' % (chip(f["state"]), esc(f["name"]), esc(say))


def fill_features(state, _):
    out = []
    for area, items in areas(of_state(state)):
        out.append('<h3 id="%s-%s">%s</h3>\n<ul class="features">' % (state, slug(area), esc(area)))
        for f in items:
            proof = '<p class="proof">%s</p>' % esc(f["proof"]) if f["proof"] else ""
            out.append('<li>%s<div><h4>%s</h4><p>%s</p>%s</div></li>' % (chip(state), name_of(f), esc(f["what"]), proof))
        out.append("</ul>")
    return "\n".join(out)


def fill_names(state, _):
    return "<ul>\n%s\n</ul>" % "\n".join("<li>%s</li>" % name_of(f) for f in of_state(state))


def fill_tally(_, __):
    return '<p class="tally">%s</p>' % " ".join("%s <span>%d</span>" % (chip(s), len(of_state(s))) for s, _ in STATES)


def fill_runs(first, __):
    rows = "\n".join(
        '<tr><th scope="row">%s</th><td data-h="Date">%s</td><td data-h="Result">%s</td><td data-h="Conditions">%s</td></tr>'
        % (esc(r["subject"]), day(r["date"]), esc(r["result"]), esc(r["conditions"])) for r in STATUS["runs"][:int(first) if first else None])
    return ('<div class="scroll"><table class="rows">\n<thead><tr><th scope="col">What was run</th><th scope="col">Date</th>'
            '<th scope="col">Result</th><th scope="col">Conditions</th></tr></thead>\n<tbody>\n%s\n</tbody></table></div>\n<p>%s</p>'
            % (rows, esc(STATUS["runs_note"])))


def fill_now(_, __):
    return "<ul>%s</ul>" % "".join("<li>%s</li>" % esc(x) for x in STATUS.get("now", []))


def fill_updated(_, __):
    return day(STATUS["updated"])


def fill_counts(_, counted):
    if not counted:
        stop("{{counts}} needs a table with {count:Name}")
    head = "".join('<th scope="col" class="num">%s</th>' % esc(n) for n in [*counted, "Together"])
    rows = []
    for key, word in VERDICTS + [(None, "Rows")]:
        n = [sum(1 for v in c if key in (None, v)) for c in counted.values()]
        rows.append('<tr><th scope="row">%s</th>%s</tr>' % (word, "".join('<td class="num">%d</td>' % x for x in n + [sum(n)])))
    return ('<div class="scroll"><table class="counts">\n<thead><tr><th scope="col">Result</th>%s</tr></thead>\n<tbody>\n%s\n</tbody></table></div>'
            % (head, "\n".join(rows)))


FILL = {"state": fill_state, "features": fill_features, "names": fill_names, "tally": fill_tally,
        "runs": fill_runs, "updated": fill_updated, "counts": fill_counts, "now": fill_now}


# ---- from a page source to HTML ------------------------------------------------------------------

def slug(text):
    return re.sub(r"[^a-z0-9]+", "-", html.unescape(text).lower()).strip("-")


def text_of(markup):
    return re.sub(r"\s+", " ", html.unescape(re.sub(r"<[^>]+>", " ", markup))).strip()


def inline(text):
    kept = []

    def keep(m):
        words = (m.group(1) or m.group(2)).strip()
        whole = ' class="nb"' if len(words) < 28 else ""  # do not break --options at a hyphen
        kept.append("<code%s>%s</code>" % (whole, esc(words, quote=False)))
        return "\0%d\0" % (len(kept) - 1)
    text = re.sub(r"``(.+?)``|`([^`]+)`", keep, text)
    text = re.sub(r"&(?![a-z#0-9]+;)", "&amp;", text)
    text = re.sub(r"<(?!/?(?:a|br|strong|em|span)\b)", "&lt;", text)
    text = re.sub(r"\*\*(.+?)\*\*", r"<strong>\1</strong>", text)
    text = re.sub(r"\[([^\]]+)\]\(([^)\s]+)\)",
                  lambda m: '<a href="%s">%s</a>' % (re.sub("^repo:", BLOB, m.group(2)), m.group(1)), text)
    return re.sub("\0(\\d+)\0", lambda m: kept[int(m.group(1))], text)


COMMENT = {"shell": "#", "dotenv": "#", "toml": "#", "text": None, "json": None, "rust": "//", "sql": "--"}


def code(language, caption, lines):
    if language not in COMMENT:
        stop("unknown code language %r" % language)
    mark, out = COMMENT[language], []
    for line in lines:
        line = esc(line, quote=False)
        if mark:
            line = re.sub(r"(^|\s)(%s.*)$" % re.escape(mark), r'\1<span class="c">\2</span>', line)
        out.append(line)
    caption = "<figcaption>%s</figcaption>" % inline(caption) if caption else ""
    return '<figure class="code">%s<pre><code>%s\n</code></pre></figure>' % (caption, "\n".join(out))


def quoted(line):
    """@@code FILE START: the fenced block of FILE whose first line, after a file name comment, starts with START."""
    _, name, start = line.split(" ", 2)
    for block in re.findall(r"^```\w+\n(.*?)^```", (ROOT / name).read_text(encoding="utf-8"), re.M | re.S):
        body = re.sub(r"\A// src/\S+\n", "", block).rstrip("\n")
        if body.startswith(start):
            return body.split("\n")
    stop("no code block in %s starts with %r" % (name, start))


def table(lines, counter, counted):
    rows = [[c.strip().replace("\1", "|") for c in l.strip()[1:-1].replace("\\|", "\1").split("|")] for l in lines]
    head, body = rows[0], rows[2:]
    if any(len(r) != len(head) for r in body):
        stop("a table row has another number of cells than its head: %s" % lines[0])
    if counter:
        at = head.index("Result")
        counted[counter] = [r[at] for r in body]
        odd = {r[at] for r in body} - {k for k, _ in VERDICTS}
        if odd:
            stop("unknown result in a table: %s" % ", ".join(odd))
        for r in body:
            r[at] = dict(VERDICTS)[r[at]]
    out = []
    for r in body:
        cells = "".join('<td data-h="%s">%s</td>' % (esc(re.sub("[`*]", "", h)), inline(c)) for h, c in zip(head[1:], r[1:]))
        out.append('<tr><th scope="row">%s</th>%s</tr>' % (inline(r[0]), cells))
    return ('<div class="scroll"><table class="rows">\n<thead><tr>%s</tr></thead>\n<tbody>\n%s\n</tbody></table></div>'
            % ("".join('<th scope="col">%s</th>' % inline(h) if h else "<td></td>" for h in head), "\n".join(out)))


ITEM = re.compile(r"( *)(-|\d+\.) (.*)")


def listing(lines, i, counted):
    """The list that starts at line i. Lines indented under an item belong to it."""
    kind = "ul" if ITEM.match(lines[i]).group(2) == "-" else "ol"
    width, items = 2 if kind == "ul" else 3, []
    while i < len(lines):
        m = ITEM.match(lines[i])
        if m and not m.group(1):
            items.append([inline(m.group(3))])
            i += 1
        elif lines[i].startswith(" " * width):
            inner = []
            while i < len(lines) and (lines[i].startswith(" " * width) or not lines[i].strip()):
                inner.append(lines[i][width:])
                i += 1
            items[-1].append(convert(inner, counted))
        elif not lines[i].strip() and i + 1 < len(lines) and re.match(r"- " if kind == "ul" else r"\d+\. ", lines[i + 1]):
            i += 1
        else:
            break
    return "<%s>\n%s\n</%s>" % (kind, "\n".join("<li>%s</li>" % "\n".join(x) for x in items), kind), i


def convert(lines, counted):
    out, i, counter = [], 0, None

    def until(end):
        nonlocal i
        got = []
        while i < len(lines) and not end(lines[i]):
            got.append(lines[i])
            i += 1
        return got

    while i < len(lines):
        line = lines[i]
        if not line.strip():
            i += 1
        elif re.match(r"#{1,4} ", line):
            level, words, ident = re.match(r"(#+) (.*?)(?: \{#([\w-]+)\})?$", line).groups()
            n = len(level)
            words = inline(words)
            ident = ident or slug(text_of(words))
            link = '<a class="anchor" href="#%s" aria-label="Link to this section">#</a>' % ident if n in (2, 3) else ""
            out.append("<h%d%s>%s%s</h%d>" % (n, ' id="%s"' % ident if n in (2, 3) else "", words, link, n))
            i += 1
        elif line.startswith("```"):
            language, caption = re.match(r"```(\w+) ?(.*)", line).groups()
            i += 1
            body = until(lambda l: l.startswith("```"))
            i += 1
            out.append(code(language, caption, quoted(body[0]) if body[0].startswith("@@code ") else body))
        elif line.startswith(":::"):
            name = line[3:].strip()
            i += 1
            body = until(lambda l: l.startswith(":::"))
            i += 1
            tag = "section" if name == "cmd" else "div"
            out.append('<%s class="%s">\n%s\n</%s>' % (tag, name, convert(body, counted), tag))
        elif line.startswith("{{"):
            out.append(line)
            i += 1
        elif line.startswith("{count:"):
            counter = line[7:-1]
            i += 1
        elif line.startswith("|"):
            out.append(table(until(lambda l: not l.startswith("|")), counter, counted))
            counter = None
        elif line.startswith("> "):
            out.append('<p class="lead">%s</p>' % inline(line[2:]))
            i += 1
        elif re.match(r"(-|\d+\.) ", line):
            made, i = listing(lines, i, counted)
            out.append(made)
        elif line.startswith("<"):
            out.append("\n".join(until(lambda l: not l.strip())))
        elif " :: " in line:
            pairs = [l.split(" :: ", 1) for l in until(lambda l: " :: " not in l)]
            out.append('<dl class="terms">\n%s\n</dl>' % "\n".join("<dt>%s</dt><dd>%s</dd>" % (inline(t), inline(d)) for t, d in pairs))
        else:
            out.append("<p>%s</p>" % inline(" ".join(until(lambda l: not l.strip() or re.match(r"(#|```|:::|\||- |\{)", l)))))
    return "\n".join(out)


def read(key):
    """Title, description and the HTML of <main> of one page."""
    path = HERE / "pages" / ((key or "index") + ".md")
    if not path.is_file():
        path = HERE / "pages" / key / "index.md"
    if not path.is_file():
        stop("there is no page for %r" % key)
    lines = path.read_text(encoding="utf-8").split("\n")
    meta = {}
    while re.match(r"[a-z]+: ", lines[0]):
        name, value = lines.pop(0).split(": ", 1)
        meta[name] = value
    counted = {}
    try:
        main = convert(lines, counted)
        main = re.sub(r"\{\{(\w+)(?::([\w-]+))?\}\}", lambda m: FILL[m.group(1)](m.group(2), counted), main)
    except KeyError as unknown:
        stop("%s: unknown block %s" % (path.name, unknown))
    ids = re.findall(r'\sid="([^"]+)"', main)
    twice = sorted({i for i in ids if ids.count(i) > 1})
    if twice:
        stop("%s: the id %s is used twice" % (path.name, ", ".join(twice)))
    return meta["title"], meta["description"], main, path


# ---- the page around it --------------------------------------------------------------------------

def sections(main):
    return [(i, text_of(re.sub(r'<a class="anchor".*?</a>', "", t)))
            for i, t in re.findall(r'<h2[^>]* id="([^"]+)"[^>]*>(.*?)</h2>', main, re.S)]


def page_list(key, main):
    landing, out = key == HOME, []
    for group, pages in NAV:
        out.append(("<div>" if landing else "") + "<h2>%s</h2>\n<ul>" % group)
        for address, name in pages:
            here, sub = address == key, ""
            if here and sections(main):
                sub = "\n<ul>\n%s\n</ul>" % "\n".join('<li><a href="#%s">%s</a></li>' % (i, esc(t)) for i, t in sections(main))
            out.append('<li><a href="/%s/"%s>%s</a>%s</li>' % (address, ' aria-current="page"' if here else "", esc(name), sub))
        out.append("</ul>" + ("</div>" if landing else ""))
    return "\n".join(out)


def pager(key, titles):
    if key not in ORDER:
        return ""
    at, out = ORDER.index(key), ['<nav class="pager" aria-label="Previous and next page">']
    if at:
        out.append('<a href="/%s/" rel="prev"><span>Previous</span>%s</a>' % (ORDER[at - 1], esc(titles[ORDER[at - 1]])))
    if at + 1 < len(ORDER):
        out.append('<a class="next" href="/%s/" rel="next"><span>Next</span>%s</a>' % (ORDER[at + 1], esc(titles[ORDER[at + 1]])))
    return "\n".join(out + ["</nav>\n"])


def shell(key, title, description, main, titles):
    landing = key == HOME
    url = site_url() + (key + "/" if key not in (HOME, LOST) else "")
    robots = '<meta name="robots" content="noindex">' if key == LOST else '<link rel="canonical" href="%s">' % url
    body = '<main id="content" class="main%s" tabindex="-1">\n%s\n%s</main>' % (" land" if landing else "", main, pager(key, titles))
    nav = page_list(key, main)
    if landing:
        frame = '%s\n<nav id="nav" class="index" aria-label="All pages">\n<div>\n%s\n</div>\n</nav>' % (body, nav)
    else:
        frame = '<div class="frame">\n<nav id="nav" class="side" aria-label="Documentation">\n%s\n</nav>\n%s\n</div>' % (nav, body)
    icons = "/assets/brand-kit/favicon/"
    return f"""<!DOCTYPE html>
<html lang="en" data-root="/">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{esc(title if landing else title + " | TenancyPro")}</title>
<meta name="description" content="{esc(description)}">
{robots}
<meta property="og:type" content="website">
<meta property="og:site_name" content="TenancyPro">
<meta property="og:title" content="{esc(title)}">
<meta property="og:description" content="{esc(description)}">
<meta property="og:url" content="{url}">
<meta property="og:image" content="{site_url()}{SOCIAL_IMAGE}">
<meta property="og:image:width" content="1120">
<meta property="og:image:height" content="280">
<meta property="og:image:alt" content="TenancyPro for Laravel Rust: a gear around a stack of databases, one of them orange">
<meta name="twitter:card" content="summary_large_image">
<meta name="theme-color" content="#FFFFFF" media="(prefers-color-scheme: light)">
<meta name="theme-color" content="#1A100C" media="(prefers-color-scheme: dark)">
<link rel="icon" href="{icons}favicon.ico" sizes="32x32">
<link rel="icon" href="{icons}favicon.svg" type="image/svg+xml">
<link rel="apple-touch-icon" href="{icons}apple-touch-icon.png">
<link rel="manifest" href="{icons}site.webmanifest">
<link rel="preload" href="/assets/fonts/instrument-sans.woff2" as="font" type="font/woff2" crossorigin>
<link rel="stylesheet" href="/assets/site.css">
<script>document.documentElement.classList.add("js");try{{var t=localStorage.getItem("tenancypro-theme");if(t)document.documentElement.dataset.theme=t}}catch(e){{}}</script>
<script src="/assets/site.js" defer></script>
</head>
<body>
<a class="skip" href="#content">Skip to the text</a>
<header class="top">
<a class="logo" href="/"><img class="for-light" src="/assets/brand/logo-light-transparent.svg" width="204" height="51" alt="TenancyPro for Laravel Rust"><img class="for-dark" src="/assets/brand/logo-dark-transparent.svg" width="204" height="51" alt="TenancyPro for Laravel Rust"></a>
<ul class="top-links">
<li><a href="/guide/">Documentation</a></li>
<li><a href="/roadmap/">Status</a></li>
<li><a href="{REPO}">GitHub</a></li>
</ul>
<div class="tools"><a class="tool menu" href="#nav">Menu</a></div>
</header>
{frame}
<footer class="foot">
<p>TenancyPro {STATUS["version"]} is in early access and is not on crates.io. It is an independent package under the MIT licence.</p>
<p><a href="{REPO}">Source on GitHub</a></p>
<p><a href="{BLOB}SECURITY.md">Report a security problem</a></p>
</footer>
</body>
</html>
"""


def relative(text, folder, where):
    """Turn links from the root of the site ("/databases/#pools") into relative ones, or into absolute
    ones below folder when it is not None (for 404.html, which is served at any depth)."""
    base = posixpath.dirname(where)

    def one(m):
        attribute, path, anchor = m.groups()
        if path.startswith("//"):
            stop("%s: links need a scheme: %s" % (where, path))
        path = path[1:] + ("index.html" if path.endswith("/") and folder is None else "")
        path = folder + path if folder is not None else posixpath.relpath(path, base or ".")
        return ' %s="%s%s"' % (attribute, path, anchor)
    text = text.replace('data-root="/"', 'data-root="%s"' % (folder if folder is not None else "../" * where.count("/")))
    return re.sub(r'\s(href|src)="(/[^"#]*)((?:#[^"]*)?)"', one, text)


def redirect(target, anchors):
    items = "\n".join('<li id="%s"><a href="/%s">%s</a></li>' % (a, to, a.replace("-", " ").capitalize()) for a, to in anchors.items())
    return f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>This page has moved | TenancyPro</title>
<meta name="robots" content="noindex">
<link rel="canonical" href="{site_url()}{target}">
<script>addEventListener("DOMContentLoaded",function(){{var a=document.querySelector(location.hash?'li[id="'+location.hash.slice(1).replace(/[^\\w-]/g,"")+'"] a':"#new")||document.getElementById("new");location.replace(a.href)}})</script>
</head>
<body>
<h1>This page has moved</h1>
<p><a id="new" href="/{target}">Go to the new page</a></p>
<ul>
{items}
</ul>
</body>
</html>
"""


def search_index(pages):
    rows = []
    for key in ORDER:
        title, _, main, _ = pages[key]
        main = re.sub(r'<a class="anchor".*?</a>|<svg.*?</svg>', " ", main, flags=re.S)
        for part in re.split(r"(?=<h[23] )", main):
            head = re.match(r'<h[23] id="([^"]+)">(.*?)</h[23]>', part, re.S)
            body = text_of(part[head.end():] if head else re.sub(r"<h1.*?</h1>", "", part))
            rows.append([key + "/index.html" + ("#" + head.group(1) if head else ""), title, text_of(head.group(2)) if head else "", body])
    lines = ",\n".join(json.dumps(r, ensure_ascii=False).replace("</", "<\\/") for r in rows)
    return "window.TENANCY_SEARCH = [\n%s\n];\n" % lines


# ---- checks and output ---------------------------------------------------------------------------

def check_links(out, folder):
    """Every link, anchor, script, picture and address of our own on every page. Links to files of
    the repository on GitHub are checked against the working copy."""
    pages = {p.resolve(): p.read_text(encoding="utf-8") for p in sorted(out.rglob("*.html"))}
    ids = {p: set(re.findall(r'\sid="([^"]+)"', t)) for p, t in pages.items()}
    bad, count = [], 0
    for path, text in pages.items():
        links = re.findall(r'\s(?:href|src)="([^"]*)"', text) + re.findall(r'\scontent="(%s[^"]*)"' % re.escape(site_url()), text)
        for link in map(html.unescape, links):
            count += 1
            where = "%s: %s" % (path.relative_to(out.resolve()).as_posix(), link)
            if link.startswith(BLOB):
                if not (ROOT / link[len(BLOB):].split("#")[0]).is_file():
                    bad.append(where)
                continue
            if link.startswith(site_url()):
                link = folder + link[len(site_url()):]
            if re.match(r"[a-z]+:", link):
                continue
            target, _, anchor = link.partition("#")
            file = path if not target else out / target[len(folder):] if target.startswith("/") else path.parent / target
            file = (file / "index.html" if file.is_dir() else file).resolve()
            if not file.is_file() or (anchor and anchor not in ids.get(file, ())):
                bad.append(where)
    if bad:
        stop("broken links:\n  " + "\n  ".join(sorted(set(bad))))
    print("%d links and anchors on %d pages resolve" % (count, len(pages)))


def build(out):
    if out.exists():
        if out.resolve() in (ROOT, *ROOT.parents) or not (out / ".nojekyll").exists():
            stop("%s is not an earlier build; remove it by hand" % out)
        shutil.rmtree(out)
    pages = {key: read(key) for key in [HOME, *ORDER, LOST]}
    used = {p[3] for p in pages.values()}
    for path in sorted((HERE / "pages").rglob("*.md")):
        if path not in used:
            stop("%s is not in NAV" % path.relative_to(ROOT).as_posix())
    titles = {key: p[0] for key, p in pages.items()}
    folder = "/" + "/".join(site_url().split("/")[3:])  # "/repository/"

    def write(address, text):
        (out / address).parent.mkdir(parents=True, exist_ok=True)
        (out / address).write_text(text, encoding="utf-8", newline="\n")

    write(".nojekyll", "")  # plain files: GitHub must not run Jekyll on them
    for key, (title, description, main, _) in pages.items():
        address = "404.html" if key == LOST else (key + "/" if key else "") + "index.html"
        write(address, relative(shell(key, title, description, main, titles), folder if key == LOST else None, address))
    for address, (target, anchors) in OLD.items():
        write(address, relative(redirect(target, anchors), None, address))
    shutil.copytree(HERE / "assets", out / "assets")
    write("assets/search.js", search_index(pages))
    for name in ["assets/brand", "assets/brand-kit/favicon"]:
        shutil.copytree(ROOT / name, out / name)
    (out / SOCIAL_IMAGE).parent.mkdir(parents=True)
    shutil.copyfile(ROOT / SOCIAL_IMAGE, out / SOCIAL_IMAGE)
    write("sitemap.xml", '<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n%s\n</urlset>\n'
          % "\n".join("<url><loc>%s</loc></url>" % esc(site_url() + (k + "/" if k else "")) for k in [HOME, *ORDER]))
    write("robots.txt", "User-agent: *\nAllow: /\nSitemap: %ssitemap.xml\n" % site_url())
    check_links(out, folder)
    print("Built %s for %s (%d files)" % (out.name, site_url(), sum(1 for f in out.rglob("*") if f.is_file())))
    actual = os.environ.get("GITHUB_REPOSITORY")
    if actual and actual.lower() != "/".join(REPO.split("/")[-2:]).lower():
        print("::warning::Cargo.toml names %s but this repository is %s. The site address and the links to the source use Cargo.toml." % (REPO, actual))


def roadmap():
    out = ["# Status and roadmap", "", "Printed from `site/status.json` by `python site/build.py --roadmap`. Change that file, not this one.",
           "", "Last updated: %s. Version %s, on crates.io." % (STATUS["updated"], STATUS["version"]), ""]
    out += ["## Now", ""] + ["- " + x for x in STATUS.get("now", [])] + [""]
    for state, word in STATES:
        out += ["## " + word, ""]
        for area, items in areas(of_state(state)):
            out += ["### " + area, ""]
            for f in items:
                proof = " " + ("Shown by: " if state == "achieved" else "") + f["proof"] if f["proof"] else ""
                out.append("- **%s.** %s%s" % (f["name"], f["what"], proof))
            out.append("")
    out += ["## Test runs", "", "| What was run | Date | Result | Conditions |", "|---|---|---|---|"]
    out += ["| %(subject)s | %(date)s | %(result)s | %(conditions)s |" % r for r in STATUS["runs"]]
    return "\n".join(out + ["", STATUS["runs_note"], ""])


if __name__ == "__main__":
    if sys.argv[1:] == ["--roadmap"]:
        sys.stdout.buffer.write(roadmap().encode("utf-8"))
    elif len(sys.argv) == 2 and not sys.argv[1].startswith("-"):
        build(Path(sys.argv[1]).absolute())
    else:
        sys.exit(__doc__)
