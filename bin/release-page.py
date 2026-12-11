#!/usr/bin/env python3
"""Build ESDiag release-notes pages in the style of the landing page.

Each release series has a small content file, site/releases/<series>/release.json.
This script turns that file into a page, using the styles and scripts from
site/index.html so release pages always match the landing page.

    bin/release-page.py render --all          rebuild every page, the index and the sitemap
    bin/release-page.py render FILE...        rebuild the given release.json files
    bin/release-page.py prompt --tag TAG ...  print the prompt that asks a model for release.json
    bin/release-page.py accept --tag TAG ...  check a model's reply on stdin and save release.json

The model only ever writes content. Layout, styles and links are fixed here.
Standard library only.
"""

import argparse
import html
import json
import pathlib
import re
import sys
import urllib.parse

ROOT = pathlib.Path(__file__).resolve().parent.parent
RELEASES = ROOT / "site" / "releases"
REPO = "https://github.com/elastic/esdiag"
SITE = "https://elastic.github.io/esdiag"
TONES = {"blue", "pink", "grey", "tealc"}
ALLOWED_LINKS = (REPO, SITE)
MEDIA = re.compile(r"^media/[\w.-]+\.(gif|png|webp|jpe?g|svg)$")
# A grid tag that reads like a command, flag or path, such as "esdiag agent ask" or "/stats".
COMMAND_LIKE = re.compile(r"(^|\s)(esdiag\S*|--?[A-Za-z][\w-]*|\.{0,2}/\S+)")
CONTEXT_LIMIT = 30_000  # characters kept from each reference file in the prompt

# Additions for release pages. Everything else comes from site/index.html.
EXTRA_CSS = """
/* release pages */
section:not(.next) .cmd { background: var(--band); color: var(--band-fg); }
.hero code, .next code { background: color-mix(in srgb, var(--band-fg) 14%, transparent); }
.note-block { margin-top: 36px; padding-left: 18px; border-left: 2px solid var(--pink); max-width: 64ch; color: var(--muted); }
.note-block b { display: block; font-family: var(--mono); font-size: 0.7rem; font-weight: 400; letter-spacing: 0.12em; text-transform: uppercase; color: var(--fg); margin-bottom: 6px; }
.next .lede, .next .note-block { color: var(--band-muted); }
.next .note-block b { color: var(--band-fg); }
.refs { font-family: var(--mono); font-size: 0.74rem; color: var(--muted); margin-top: 24px; }
.refs a, .links a { color: inherit; }
.next .refs { color: var(--band-muted); }
.links { display: flex; flex-wrap: wrap; gap: 8px 24px; margin-top: 28px; color: var(--muted); font-size: 0.95rem; }
.opts dt a { color: var(--accent); }
.grid6 .tag { letter-spacing: 0.04em; }
.media { margin: 44px 0 0; }
.media img { display: block; max-width: 100%; height: auto; border: 1px solid var(--rule); border-radius: 4px; }
.media figcaption { font-family: var(--mono); font-size: 0.74rem; color: var(--muted); margin-top: 10px; }
.next .media img { border-color: var(--band-rule); }
.next .media figcaption { color: var(--band-muted); }
@media (min-width: 801px) { .pipe.n2 { grid-template-columns: repeat(2, 1fr); } .pipe.n3 { grid-template-columns: repeat(3, 1fr); } }
"""

EXTRA_JS = """
/* copy buttons on every command after the hero */
document.querySelectorAll('.cmd button:not(#copy-cmd)').forEach(function (btn) {
  btn.addEventListener('click', function () {
    var el = btn.parentNode.querySelector('span');
    var done = function () { btn.textContent = 'Copied'; setTimeout(function () { btn.textContent = 'Copy'; }, 1500); };
    var select = function () { var r = document.createRange(); r.selectNodeContents(el); var s = getSelection(); s.removeAllRanges(); s.addRange(r); };
    try { navigator.clipboard.writeText(el.textContent).then(done, select); } catch (e) { select(); }
  });
});
"""


# --------------------------------------------------------------------------
# Rendering
# --------------------------------------------------------------------------

def esc(text):
    return html.escape(str(text), quote=True)


def rich(text):
    """Escape text, then turn `backticks` into <code>."""
    return re.sub(r"`([^`]+)`", r"<code>\1</code>", html.escape(str(text), quote=False))


def two_tone(tag, title, tone):
    first, second = title
    return f'<{tag}><span>{rich(first)}</span><span class="{tone}">{rich(second)}</span></{tag}>'


def cmd(text, ids=False):
    span = ' id="cmd-text"' if ids else ""
    button = ' id="copy-cmd"' if ids else ""
    return f'<div class="cmd"><span{span}>{esc(text)}</span><button type="button"{button}>Copy</button></div>'


def block_pipe(b):
    items = "".join(f"<li><h3>{rich(i['title'])}</h3><p>{rich(i['text'])}</p></li>" for i in b["items"])
    return f'<ol class="pipe n{len(b["items"])}">{items}</ol>'


def block_commands(b):
    return '<div class="hero-row">' + "".join(cmd(c) for c in b["items"]) + "</div>"


def block_note(b):
    return f'<p class="note-block"><b>{rich(b["label"])}</b>{rich(b["text"])}</p>'


def block_refs(b):
    links = ", ".join(f'<a href="{REPO}/issues/{int(n)}">#{int(n)}</a>' for n in b["items"])
    return f'<p class="refs">Details: {links}</p>'


def block_opts(b):
    def term(i):
        label = rich(i["term"])
        return f'<a href="{esc(i["href"])}">{label}</a>' if i.get("href") else label
    rows = "".join(f"<dt>{term(i)}</dt><dd>{rich(i['text'])}</dd>" for i in b["items"])
    return f'<dl class="opts">{rows}</dl>'


def block_grid(b):
    cells = "".join(
        f'<div><p class="tag">{rich(i["tag"])}</p><h3>{rich(i["title"])}</h3><p>{rich(i["text"])}</p></div>'
        for i in b["items"]
    )
    return f'<div class="grid6">{cells}</div>'


def block_cols(b):
    cells = "".join(
        f'<div><p class="k">{rich(i["k"])}</p><h3>{rich(i["title"])}</h3><p>{rich(i["text"])}</p></div>'
        for i in b["items"]
    )
    return f'<div class="cols">{cells}</div>'


def block_chips(b):
    items = "".join(f"<li>{rich(i)}</li>" for i in b["items"])
    return f'<ul class="chips" aria-label="{esc(b.get("label", ""))}">{items}</ul>'


def block_raw(b):
    left, right = b["left"], b["right"]
    rows = "".join(f"<li>{rich(i)}</li>" for i in left["items"])
    return (
        '<div class="raw">'
        f'<div class="box"><p class="lab">{rich(left["label"])}</p>'
        # The list is repeated once so the scroll animation loops seamlessly,
        # and hidden from screen readers as on the landing page.
        f'<div class="scroll" aria-hidden="true"><ul>{rows}{rows}</ul></div></div>'
        '<div class="arrow" aria-hidden="true"></div>'
        f'<div class="box insight"><p class="lab">{rich(right["label"])}</p>'
        f'<h3>{rich(right["title"])}</h3><p>{rich(right["text"])}</p></div>'
        "</div>"
    )


def block_buttons(b):
    return '<div class="hero-row">' + "".join(
        f'<a class="btn" href="{esc(i["href"])}">{rich(i["label"])}</a>' for i in b["items"]
    ) + "</div>"


def block_links(b):
    return '<p class="links">' + "".join(
        f'<a href="{esc(i["href"])}">{rich(i["label"])}</a>' for i in b["items"]
    ) + "</p>"


def block_media(b):
    caption = f'<figcaption>{rich(b["caption"])}</figcaption>' if b.get("caption") else ""
    return f'<figure class="media"><img src="{esc(b["src"])}" alt="{esc(b["alt"])}" loading="lazy">{caption}</figure>'


BLOCKS = {
    "pipe": block_pipe, "commands": block_commands, "note": block_note, "refs": block_refs,
    "opts": block_opts, "grid": block_grid, "cols": block_cols, "chips": block_chips,
    "raw": block_raw, "buttons": block_buttons, "links": block_links, "media": block_media,
}


def section(s):
    cls = "next" if s.get("band") else ("rule-top" if s.get("rule") else "")
    parts = [f'<p class="eyebrow">{rich(s["eyebrow"])}</p>', two_tone("h2", s["title"], s.get("tone", "blue"))]
    if s.get("lede"):
        parts.append(f'<p class="lede">{rich(s["lede"])}</p>')
    parts += [BLOCKS[b["type"]](b) for b in s.get("blocks", [])]
    attr = f' class="{cls}"' if cls else ""
    return f"<section{attr}>\n  <div class=\"wrap\">\n    " + "\n    ".join(parts) + "\n  </div>\n</section>"


def extract(pattern, text, what):
    m = re.search(pattern, text, re.S)
    if not m:
        sys.exit(f"Could not find {what} in the template")
    return m.group(1)


def render(data, template, url):
    style = extract(r"<style>(.*?)</style>", template, "<style>")
    script = extract(r"<script>(.*?)</script>", template, "<script>")
    fonts = extract(r'(<link rel="stylesheet" href="https://fonts\.googleapis\.com[^>]*>)', template, "the fonts link")
    hero = data["hero"]
    # A short ticker is repeated so the marquee still fills a wide screen.
    words = list(data["ticker"])
    while len(words) < 8:
        words += data["ticker"]
    ticker = "".join(f"<span>{rich(t)}</span>" for t in words)
    if hero.get("command"):
        hero_cmd = cmd(hero["command"], ids=True)
    else:
        # The landing page script expects these two ids; keep them present but
        # out of sight when a release has no headline command.
        hero_cmd = '<span hidden><span id="cmd-text"></span><button type="button" id="copy-cmd" tabindex="-1"></button></span>'
    return f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<title>{esc(data['title'])}</title>
<meta name="description" content="{esc(data['description'])}">
<link rel="canonical" href="{url}">
<meta property="og:type" content="article">
<meta property="og:url" content="{url}">
<meta property="og:title" content="{esc(data['title'])}">
<meta property="og:description" content="{esc(data['description'])}">
{fonts}
<style>{style}{EXTRA_CSS}</style>
</head>
<body>

<header class="hero">
  <canvas id="net" aria-hidden="true"></canvas>
  <div class="wrap">
    <p class="eyebrow">{rich(hero['eyebrow'])}</p>
    {two_tone('h1', hero['title'], 'tealc')}
    <p class="lede">{rich(hero['lede'])}</p>
    <div class="hero-row">
      <a class="btn" href="{esc(hero['cta']['href'])}">{rich(hero['cta']['label'])}</a>
      {hero_cmd}
    </div>
  </div>
</header>

<div class="ticker" aria-hidden="true">
  <div class="track">
    {ticker}
    {ticker}
  </div>
</div>

{chr(10).join(section(s) for s in data['sections'])}

<script>{script}{EXTRA_JS}</script>
</body>
</html>
"""


# --------------------------------------------------------------------------
# Validation
# --------------------------------------------------------------------------

def allowed_link(href):
    """True for the repository or the ESDiag site themselves, or a path under either.

    A plain prefix test would also accept look-alikes such as
    https://github.com/elastic/esdiag-other, so the next character must end the
    host and path segment.
    """
    if not isinstance(href, str):
        return False
    # Browsers read a backslash as a slash and drop whitespace and control
    # characters, so none of those may appear anywhere in a link.
    if "\\" in href or any(c.isspace() or ord(c) < 32 for c in href):
        return False
    for base in ALLOWED_LINKS:
        if href == base:
            return True
        if href.startswith((base + "/", base + "#", base + "?")):
            # A "." or ".." path segment, plain or percent-encoded, would let
            # the browser climb out of the repository or site after it
            # normalizes the address.
            path = re.split(r"[?#]", href[len(base):], maxsplit=1)[0]
            decoded = None
            while decoded != path:
                decoded, path = path, urllib.parse.unquote(path)
            if "\\" in path:
                return False
            return not any(segment in (".", "..") for segment in path.split("/"))
    return False


def validate(data, folder=None):
    """Return a list of problems with a release.json document (empty when valid)."""
    errors = []

    def text(obj, key, where, required=True):
        value = obj.get(key) if isinstance(obj, dict) else None
        if value is None and not required:
            return
        if not isinstance(value, str) or not value.strip():
            errors.append(f"{where}.{key} must be a non-empty string")

    def title(obj, where):
        value = obj.get("title") if isinstance(obj, dict) else None
        if not (isinstance(value, list) and len(value) == 2 and all(isinstance(t, str) and t.strip() for t in value)):
            errors.append(f"{where}.title must be a list of two strings")

    def link(obj, where):
        text(obj, "label", where)
        href = obj.get("href") if isinstance(obj, dict) else None
        if not allowed_link(href):
            errors.append(f"{where}.href must be {REPO} or {SITE}, or a page under one of them")

    def items(block, where, low, high, keys=None):
        value = block.get("items")
        if not isinstance(value, list) or not low <= len(value) <= high:
            errors.append(f"{where}.items must be a list of {low} to {high} entries")
            return []
        for n, item in enumerate(value):
            if keys is None:
                if not isinstance(item, str) or not item.strip():
                    errors.append(f"{where}.items[{n}] must be a non-empty string")
            elif not isinstance(item, dict):
                errors.append(f"{where}.items[{n}] must be an object")
            else:
                for key in keys:
                    text(item, key, f"{where}.items[{n}]")
        return value

    if not isinstance(data, dict):
        return ["the document must be a JSON object"]
    for key in ("version", "series", "title", "description"):
        text(data, key, "release")

    hero = data.get("hero")
    if not isinstance(hero, dict):
        errors.append("hero must be an object")
    else:
        text(hero, "eyebrow", "hero")
        text(hero, "lede", "hero")
        text(hero, "command", "hero", required=False)
        title(hero, "hero")
        link(hero.get("cta"), "hero.cta")

    ticker = data.get("ticker")
    if not (isinstance(ticker, list) and 3 <= len(ticker) <= 12 and all(isinstance(t, str) and t.strip() for t in ticker)):
        errors.append("ticker must be a list of 3 to 12 short strings")

    sections = data.get("sections")
    if not isinstance(sections, list) or not 2 <= len(sections) <= 9:
        return errors + ["sections must be a list of 2 to 9 sections"]
    if sum(1 for s in sections if isinstance(s, dict) and s.get("band")) > 1:
        errors.append("only one section may set band (the navy band appears once per page)")

    for si, s in enumerate(sections):
        where = f"sections[{si}]"
        if not isinstance(s, dict):
            errors.append(f"{where} must be an object")
            continue
        text(s, "eyebrow", where)
        text(s, "lede", where, required=False)
        title(s, where)
        if s.get("tone", "blue") not in TONES:
            errors.append(f"{where}.tone must be one of {sorted(TONES)}")
        blocks = s.get("blocks", [])
        if not isinstance(blocks, list):
            errors.append(f"{where}.blocks must be a list")
            continue
        for bi, b in enumerate(blocks):
            bw = f"{where}.blocks[{bi}]"
            kind = b.get("type") if isinstance(b, dict) else None
            if kind not in BLOCKS:
                errors.append(f"{bw}.type must be one of {sorted(BLOCKS)}")
            elif kind == "pipe":
                items(b, bw, 2, 4, ("title", "text"))
            elif kind == "commands":
                items(b, bw, 1, 3)
            elif kind == "note":
                text(b, "label", bw)
                text(b, "text", bw)
            elif kind == "refs":
                value = b.get("items")
                if not (isinstance(value, list) and value and all(isinstance(n, int) and n > 0 for n in value)):
                    errors.append(f"{bw}.items must be a list of issue or pull request numbers")
            elif kind == "opts":
                for n, item in enumerate(items(b, bw, 1, 10, ("term", "text"))):
                    if isinstance(item, dict) and "href" in item and not allowed_link(item["href"]):
                        errors.append(f"{bw}.items[{n}].href must be {REPO} or {SITE}, or a page under one of them")
            elif kind == "grid":
                if len(items(b, bw, 3, 6, ("tag", "title", "text"))) not in (3, 6):
                    errors.append(f"{bw}.items must have exactly 3 or 6 entries")
            elif kind == "cols":
                items(b, bw, 3, 3, ("k", "title", "text"))
            elif kind == "chips":
                items(b, bw, 1, 8)
            elif kind == "raw":
                left, right = b.get("left"), b.get("right")
                if not isinstance(left, dict) or not isinstance(right, dict):
                    errors.append(f"{bw} needs left and right objects")
                else:
                    text(left, "label", f"{bw}.left")
                    items(left, f"{bw}.left", 3, 10)
                    for key in ("label", "title", "text"):
                        text(right, key, f"{bw}.right")
            elif kind in ("buttons", "links"):
                value = b.get("items")
                if not isinstance(value, list) or not 1 <= len(value) <= 4:
                    errors.append(f"{bw}.items must be a list of 1 to 4 links")
                else:
                    for n, item in enumerate(value):
                        link(item, f"{bw}.items[{n}]")
            elif kind == "media":
                text(b, "alt", bw)
                text(b, "caption", bw, required=False)
                src = b.get("src")
                if not (isinstance(src, str) and MEDIA.match(src)):
                    errors.append(f"{bw}.src must be a file under media/, such as media/init.gif")
                elif folder is not None and not (folder / src).is_file():
                    errors.append(f"{bw}.src points to {src}, which does not exist next to release.json")
    return errors


def strings(node):
    if isinstance(node, str):
        yield node
    elif isinstance(node, dict):
        for value in node.values():
            yield from strings(value)
    elif isinstance(node, list):
        for value in node:
            yield from strings(value)


def ungrounded(data, sources):
    """Commands and `code` strings in the content that the sources never mention.

    This is a prompt for the reviewer, not proof of accuracy. It covers only
    text shown as code (backticked strings, command blocks, the hero command
    and command-like grid tags), and it looks for that exact text anywhere in
    the sources. It does not check prose claims, feature names or numbers, and
    a short string such as `process` can match by coincidence.
    """
    wanted = set()
    for value in strings(data):
        wanted.update(re.findall(r"`([^`]+)`", value))
    if data.get("hero", {}).get("command"):
        wanted.add(data["hero"]["command"])
    for s in data.get("sections", []):
        for b in s.get("blocks", []):
            if b.get("type") == "commands":
                wanted.update(b["items"])
            elif b.get("type") == "grid":
                # Grid tags are shown as code without backticks, so check the
                # ones that read like a command.
                wanted.update(i["tag"] for i in b["items"] if COMMAND_LIKE.search(i["tag"]))
    flat = " ".join(sources.split())
    return sorted(w for w in wanted if " ".join(w.split()) not in flat)


# --------------------------------------------------------------------------
# Commands
# --------------------------------------------------------------------------

def series_of(tag):
    if not re.fullmatch(r"\d+\.\d+\.\d+", tag):
        sys.exit(f"{tag!r} is not a numbered release tag such as 0.17.0")
    return tag.rsplit(".", 1)[0]


def changelog_section(text, tag):
    """The CHANGELOG.md section for a release: '## [0.17.0]' or the older '## [0.12]'."""
    for name in (tag, series_of(tag)):
        m = re.search(rf"^## \[{re.escape(name)}\].*?(?=^## \[|\Z)", text, re.S | re.M)
        if m:
            return m.group(0).strip()
    return ""


def read_sources(args):
    notes = args.notes.read_text(encoding="utf-8").strip()
    if not notes:
        sys.exit(f"{args.notes} is empty: there are no release notes to work from")
    extra = []
    if args.changelog and args.changelog.is_file():
        found = changelog_section(args.changelog.read_text(encoding="utf-8"), args.tag)
        if found:
            extra.append(("CHANGELOG.md", found))
    for path in args.context or []:
        if path.is_file():
            extra.append((path.name, path.read_text(encoding="utf-8", errors="replace")))
    return notes, extra


def cmd_prompt(args):
    series = series_of(args.tag)
    notes, extra = read_sources(args)
    out = [
        args.instructions.read_text(encoding="utf-8").strip(),
        "## Example\n\nThis is the content file for ESDiag 0.17. Match its structure and voice, not its topics.\n\n"
        "```json\n" + args.example.read_text(encoding="utf-8").strip() + "\n```",
        f"## The release to write\n\n- Tag: {args.tag}\n- Series: {series}\n"
        f"- Release page: {REPO}/releases/tag/{args.tag}\n- Changelog: {REPO}/blob/main/CHANGELOG.md\n"
        f"- Overview: {SITE}/",
        "## Release notes\n\n" + notes,
    ]
    for name, body in extra:
        out.append(f"## Reference: {name}\n\nUse this only to check commands, flags and names.\n\n{body[:CONTEXT_LIMIT]}")
    out.append("Reply with the JSON object only.")
    print("\n\n".join(out))


def extract_json(reply):
    fenced = re.search(r"```(?:json)?\s*(\{.*\})\s*```", reply, re.S)
    candidate = fenced.group(1) if fenced else reply[reply.find("{"): reply.rfind("}") + 1]
    try:
        return json.loads(candidate)
    except json.JSONDecodeError as err:
        sys.exit(f"The model's reply is not valid JSON: {err}")


def cmd_accept(args):
    series = series_of(args.tag)
    notes, extra = read_sources(args)
    data = extract_json(sys.stdin.read())
    if isinstance(data, dict):
        # The tag decides these, not the model.
        data["version"], data["series"] = args.tag, series
    errors = validate(data)
    if errors:
        sys.exit("The model's reply does not fit the release.json format:\n- " + "\n- ".join(errors))
    out = args.out or RELEASES / series / "release.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"Wrote {out}")

    missing = ungrounded(data, "\n".join([notes] + [body for _, body in extra]))
    if missing:
        report = ("### Commands to double-check\n\nThese are shown as code on the page, but their exact text is not in "
                  "the release notes or reference docs:\n\n" + "\n".join(f"- `{m}`" for m in missing) + "\n")
    else:
        report = ("### Commands to double-check\n\nNone: everything shown as code on the page appears, as exact text, "
                  "in the release notes or reference docs.\n")
    report += ("\nThis check covers only text shown as code. It does not check feature names, numbers or other "
               "claims in the prose, so the page still needs reading against the release notes.\n")
    print(report)
    if args.report:
        args.report.write_text(report, encoding="utf-8")


def index_data(releases):
    newest = releases[0]["series"]
    return {
        "title": "ESDiag Release Notes — Elastic Stack Diagnostics",
        "description": "What's new in each release of Elastic Stack Diagnostics (ESDiag).",
        "hero": {
            "eyebrow": "ESDiag · Release notes",
            "title": ["What's new", "in ESDiag."],
            "lede": f"Highlights from each ESDiag release. The newest is {newest}.",
            "cta": {"label": "All releases on GitHub", "href": f"{REPO}/releases"},
        },
        "ticker": [f"ESDiag {r['series']}" for r in releases],
        "sections": [
            {
                "eyebrow": "Releases",
                "title": ["Pick", "a release."],
                "tone": "blue",
                "blocks": [{"type": "opts", "items": [
                    {"term": f"ESDiag {r['series']}", "href": f"{r['series']}/", "text": r["hero"]["lede"]}
                    for r in releases
                ]}],
            },
            {
                "rule": True,
                "eyebrow": "New to ESDiag",
                "title": ["Start with", "the overview."],
                "tone": "pink",
                "blocks": [{"type": "buttons", "items": [{"label": "ESDiag overview", "href": f"{SITE}/"}]}],
            },
        ],
    }


def update_sitemap(path, urls):
    text = path.read_text(encoding="utf-8")
    for url in urls:
        if f"<loc>{url}</loc>" not in text:
            text = text.replace("</urlset>", f"  <url>\n    <loc>{url}</loc>\n  </url>\n</urlset>")
    path.write_text(text, encoding="utf-8")


def cmd_render(args):
    template = args.template.read_text(encoding="utf-8")
    paths = sorted(RELEASES.glob("*/release.json")) if args.all else args.content
    if not paths:
        sys.exit("Nothing to render: pass release.json files or --all")
    releases = []
    for path in paths:
        data = json.loads(path.read_text(encoding="utf-8"))
        errors = validate(data, folder=path.parent)
        if not errors and data["series"] != path.parent.name:
            errors.append(f"series is {data['series']!r} but the file is in the {path.parent.name!r} folder")
        if errors:
            sys.exit(f"{path} is not valid:\n- " + "\n- ".join(errors))
        out = path.with_name("index.html")
        out.write_text(render(data, template, f"{SITE}/releases/{data['series']}/"), encoding="utf-8")
        print(f"Wrote {out}")
        releases.append(data)
    if args.all:
        releases.sort(key=lambda r: [int(n) for n in r["series"].split(".")], reverse=True)
        index = RELEASES / "index.html"
        index.write_text(render(index_data(releases), template, f"{SITE}/releases/"), encoding="utf-8")
        print(f"Wrote {index}")
        sitemap = ROOT / "site" / "sitemap.xml"
        if sitemap.is_file():
            update_sitemap(sitemap, [f"{SITE}/releases/"] + [f"{SITE}/releases/{r['series']}/" for r in releases])
            print(f"Updated {sitemap}")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="command", required=True)

    r = sub.add_parser("render", help="build pages from release.json files")
    r.add_argument("content", nargs="*", type=pathlib.Path, help="release.json files to render")
    r.add_argument("--all", action="store_true", help="render every release, the index and the sitemap")
    r.add_argument("--template", type=pathlib.Path, default=ROOT / "site" / "index.html",
                   help="landing page to take styles and scripts from")
    r.set_defaults(run=cmd_render)

    for name, run, helptext in (("prompt", cmd_prompt, "print the prompt for a model"),
                                ("accept", cmd_accept, "check a model's reply on stdin and save release.json")):
        p = sub.add_parser(name, help=helptext)
        p.add_argument("--tag", required=True, help="release tag, such as 0.17.0")
        p.add_argument("--notes", required=True, type=pathlib.Path, help="file holding the release notes")
        p.add_argument("--changelog", type=pathlib.Path, help="CHANGELOG.md to take this release's section from")
        p.add_argument("--context", action="append", type=pathlib.Path,
                       help="extra reference file, such as docs/command-line.md (repeatable)")
        p.set_defaults(run=run)
        if name == "prompt":
            p.add_argument("--instructions", type=pathlib.Path, default=ROOT / ".github" / "release-page-prompt.md")
            p.add_argument("--example", type=pathlib.Path, default=RELEASES / "0.17" / "release.json")
        else:
            p.add_argument("--out", type=pathlib.Path, help="where to save release.json")
            p.add_argument("--report", type=pathlib.Path, help="write the grounding report to this file")

    args = ap.parse_args()
    args.run(args)


if __name__ == "__main__":
    main()
