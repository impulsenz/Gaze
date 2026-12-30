#!/usr/bin/env python3
"""Settings audit: which settings in src/config.rs are used where.

For every `pub` field of every struct in src/config.rs, counts how often it
is mentioned in the other Rust modules, read by config.rs's own functions, and
mentioned by the web page (static/app.js, static/index.html). Prints:

  * fields that nothing uses, and fails (candidates for removal: check
    migrations and serde compatibility first — never drop a setting a saved
    settings file may still contain without a migration);
  * fields only the web page mentions (stored for the page: fine, but check
    the page really reads them, not just passes them back);
  * "Settings → …" in a text, a message or a document that names no page of
    the settings menu (it was renamed since), and fails.

Run from the repository root:  python3 tools/audit/config_usage.py
"""
import glob
import html
import os
import re
import sys
from collections import Counter

cfg = open("src/config.rs", encoding="utf8").read()
structs = {}
for m in re.finditer(r"pub struct (\w+)\s*\{(.*?)\n\}", cfg, re.S):
    structs[m.group(1)] = re.findall(r"^\s*pub (\w+):", m.group(2), re.M)

# (What config.rs reads itself: `x.field`, but for one only copied from another camera's settings.)
own = re.sub(r"self\.(\w+) = from\.\1\b", "", cfg.split("#[cfg(test)]")[0])
rust = ""
for root, _, files in os.walk("src"):
    for f in files:
        p = os.path.join(root, f)
        if f.endswith(".rs") and p != os.path.join("src", "config.rs"):
            rust += open(p, encoding="utf8").read() + "\n"
web = open("static/app.js", encoding="utf8").read() + open("static/index.html", encoding="utf8").read()

in_rust = Counter(re.findall(r"[.\s{(](\w+)", rust)) + Counter(re.findall(r"\.(\w+)", own))
in_web = Counter(re.findall(r"\w+", web))

total = 0
web_only = []
unused = []
for st, fields in structs.items():
    for f in fields:
        total += 1
        if not in_rust[f] and not in_web[f]:
            unused.append(f"{st}.{f}")
        elif not in_rust[f]:
            web_only.append(f"{st}.{f}")

print(f"{len(structs)} structs, {total} settings")
print(f"\nNot used ({len(unused)}):")
for u in unused:
    print("  ", u)
print(f"\nMentioned only by the web page ({len(web_only)}):")
for u in web_only:
    print("  ", u)

# The names in the menu, and what they are called for short: "Backup" for "Backup (cloud / NAS)", but not "Voice & talking".
index = open("static/index.html", encoding="utf8").read()
menu = [html.unescape(n) for n in re.findall(r'<a href="#settings/\w+" data-s="\w+">(.*?)</a>', index)]
known = "|".join([re.escape(n) for n in menu] + [re.escape(re.split(r" & | \(|, ", n)[0]) + r"(?! &|, \w+ &)" for n in menu])
# Settings of others: Windows, GitHub, Home Assistant, a camera's own page.
others = "Actions|Secrets and variables|Apps|System → Power|Time & language|Automations & scenes|Devices|ONVIF|LAN live view"
wrong = []
for f in ["README.md", "UPDATES.md", "static/app.js", "static/index.html", "static/camera-brands.json"] + glob.glob("docs/*.md") + glob.glob("src/**/*.rs", recursive=True):
    if "AUDIT" in f or "PERFORMANCE" in f:
        continue  # (what was found once, as it was then)
    text = html.unescape(open(f, encoding="utf8").read()).replace("\\u2192", "→")
    text = re.sub(r"\n\s*(?://[/!]?)?\s*|\*\*|</?[a-z]+>", " ", text)
    for m in re.finditer(r"Settings +→ +(?!(?:" + known + "|" + others + r")\b|\{NAME\})(.{0,40})", text):
        wrong.append(f"{f}: Settings → {m.group(1)}")
print(f"\nNo such settings page ({len(wrong)}):")
for w in wrong:
    print("  ", w)
sys.exit(1 if unused or wrong else 0)
