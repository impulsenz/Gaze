#!/usr/bin/env python3
"""Style sheet check (static/app.css). Fails when it finds one of these:

  * a selector with rules at two places under the same @media: the later one
    overrides the earlier bit by bit, and nobody knows any more which counts.
    Edit the first one. (Under another @media it may have a rule of its own.)
  * a variable used but set nowhere (the browser then ignores the whole line),
    or set but never used; the page (static/*.js, *.html) may do either too;
  * @keyframes that nothing uses.

Run from the repository root:  python3 tools/audit/css_duplicates.py
"""
import glob
import re
import sys
from collections import defaultdict

css = open("static/app.css", encoding="utf8").read()
page = "".join(open(f, encoding="utf8").read() for f in glob.glob("static/*.js") + glob.glob("static/*.html"))
# (Comments out, their lines kept for the numbers.)
css = re.sub(r"/\*.*?\*/", lambda m: "\n" * m.group().count("\n"), css, flags=re.S)

rules = defaultdict(list)  # (conditions, selector) → lines
inside = []  # the heads of the blocks around this place
at = 0
for m in re.finditer(r"[{}]", css):
    head = " ".join(css[at:m.start()].split(";")[-1].split())
    if m.group() == "{":
        if not head.startswith("@") and not any(h.startswith("@keyframes") for h in inside):
            selector = re.sub(r"\s*([,>+~])\s*", r"\1", head)
            rules[" ".join(inside), selector].append(css.count("\n", 0, m.start()) + 1)
        inside.append(head)
    else:
        inside.pop()
    at = m.end()

found = [f"{s}{f' ({c})' if c else ''}: rules on lines {', '.join(map(str, lines))}" for (c, s), lines in rules.items() if len(lines) > 1]
both = css + page
is_set = set(re.findall(r"(--[\w-]+)['\"`]?\s*:", both)) | set(re.findall(r"setProperty\(\s*['\"`](--[\w-]+)", page))
is_used = set(re.findall(r"var\(\s*(--[\w-]+)", both)) | set(re.findall(r"(?<!setProperty\()['\"`](--[\w-]+)['\"`]\s*[,)+]", page))
# (The page also puts names together, `var(--sc-${colour})`: then the last part has to be somewhere in it.)
parts = [v for v in is_used if v.endswith("-")]
is_used |= {v for v in is_set for p in parts if v.startswith(p) and re.search(rf"(?<![\w-]){re.escape(v[len(p):])}(?![\w-])", page)}
found += [f"{v} is used but set nowhere" for v in sorted(is_used - is_set) if v not in parts]
found += [f"{v} is set but never used" for v in sorted(is_set - is_used)]
found += [f"@keyframes {k} is never used" for k in re.findall(r"@keyframes\s+([\w-]+)", css) if len(re.findall(rf"(?<![\w-]){re.escape(k)}(?![\w-])", both)) < 2]

print(f"{len(rules)} rules, {len(is_set)} variables: {len(found) or 'nothing'} to look at")
for f in found:
    print("  -", f)
sys.exit(1 if found else 0)
