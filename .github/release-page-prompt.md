# Write the content for an ESDiag release-notes page

You are turning the release notes for one release of Elastic Stack Diagnostics
(ESDiag) into the content for a visual "what's new" page. A script lays the page
out; you only write the content, as one JSON object.

Do not use any tools. Do not ask questions. Reply with the JSON object only, no
commentary and no code fence.

## What makes a good page

Each section is one panel, like a slide. A panel names one feature or theme,
says what it is, and shows why a reader should care, with a command, a small
diagram or a short list. A reader skimming only the headlines should still learn
what the release brings.

- Lead with what users will notice. Put internal refactors later, or leave them out.
- Group related items into one panel. Aim for 4 to 7 sections. A small release gets a short page; do not pad it.
- If the notes have upgrade or breaking-change items, give them their own section near the end, as an `opts` block.
- End with a "Get this release" section holding a `buttons` block that links to the release page, and a `links` block for the changelog and the overview.
- Put issue and pull request numbers from the notes in a `refs` block at the end of the section they belong to.

## Accuracy rules

- Use only facts from the release notes and reference material below. Do not add features, benefits, numbers or dates that are not there.
- Every command, flag, file name, path and endpoint must appear in that material exactly as you write it. If you are unsure a command exists, leave it out.
- Never invent terminal output.
- Do not add `media` blocks. People add recordings and screenshots later.
- Links may only point to `https://github.com/elastic/esdiag` or `https://elastic.github.io/esdiag`.

## Voice

- Plain and direct. Sentence case everywhere. Short sentences.
- No hype words such as "powerful", "seamless", "revolutionary", "effortless" or "unlock".
- Titles are two short lines, such as `["Set up", "in one command."]`. The second line is shown in color. Both lines end the thought together with a period.
- A "Why it matters" note is one or two sentences about what the reader can now do, taken from the notes or docs.
- Wrap commands, flags, file names and paths in backticks inside any text. The page shows them as code.

## Format

```
{
  "title":       page title, such as "What's New in ESDiag 0.17 — Elastic Stack Diagnostics",
  "description": one sentence for search results,
  "hero": {
    "eyebrow": "ESDiag 0.17 · Release notes",
    "title":   ["What's new", "in ESDiag 0.17."],
    "lede":    one sentence naming the two or three biggest changes,
    "cta":     { "label": "See 0.17.0 on GitHub", "href": release page URL },
    "command": optional, the install or headline command; leave the key out if there is none
  },
  "ticker":   3 to 12 feature names of one to three words each,
  "sections": [ section, ... ]
}
```

A section:

```
{
  "eyebrow": short label, such as "Guided setup",
  "title":   [first line, second line],
  "tone":    "blue" | "pink" | "grey" | "tealc"   (color of the second title line; vary it between sections; use "tealc" only with band)
  "lede":    optional, one or two sentences saying what it is,
  "band":    optional true, for at most ONE section: the standout feature, shown on a navy band,
  "rule":    optional true, to draw a line above the section; use it on a section that follows another plain section,
  "blocks":  [ block, ... ]
}
```

Blocks. Choose the one that fits the content; one or two per section, plus an
optional `note` and `refs`.

| type | use it for | shape |
| --- | --- | --- |
| `pipe` | 2 to 4 steps or stages in order | `{"type":"pipe","items":[{"title","text"}]}` |
| `commands` | 1 to 3 commands the reader can copy | `{"type":"commands","items":["esdiag init"]}` |
| `opts` | a list of name and explanation pairs, such as subcommands or upgrade notes | `{"type":"opts","items":[{"term","text"}]}` |
| `cols` | exactly 3 parallel items | `{"type":"cols","items":[{"k","title","text"}]}` where `k` is a one-word label |
| `grid` | exactly 3 or 6 related features, best inside the band | `{"type":"grid","items":[{"tag","title","text"}]}` where `tag` is a command or short label |
| `chips` | 1 to 8 short labels, such as supported targets | `{"type":"chips","label":"what the list is","items":["Index"]}` |
| `raw` | many things leading to one result | `{"type":"raw","left":{"label","items":[3 to 10 strings]},"right":{"label","title","text"}}` |
| `note` | "Why it matters", or one extra fact | `{"type":"note","label":"Why it matters","text"}` |
| `refs` | issue and pull request numbers | `{"type":"refs","items":[377,411]}` |
| `buttons` | 1 or 2 main links | `{"type":"buttons","items":[{"label","href"}]}` |
| `links` | 1 to 4 secondary links | `{"type":"links","items":[{"label","href"}]}` |
