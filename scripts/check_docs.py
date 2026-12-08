#!/usr/bin/env python3
"""Automated perfect-docs checker for Twelve Humans.

Verifies:
1. Every internal link and #anchor across docs/site/*.html resolves.
2. Every <img src=...> asset exists on disk.
3. Every Reference entry (<article class="ref-entry">) links to Learn (learn.html#...).
4. Every CLI subcommand in crates/th-cli/src/main.rs has a matching Reference entry.
5. Regenerates/checks docs/urls.txt and fails if any previously published URL disappeared without a redirect.
"""

import argparse
import re
import sys
from html.parser import HTMLParser
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SITE_DIR = ROOT / "docs" / "site"
URLS_PATH = ROOT / "docs" / "urls.txt"
CLI_MAIN = ROOT / "crates" / "th-cli" / "src" / "main.rs"


class PageParser(HTMLParser):
    def __init__(self) -> None:
        super().__init__()
        self.ids: set[str] = set()
        self.links: list[str] = []
        self.images: list[str] = []
        self.in_ref_entry = False
        self.ref_entries: list[tuple[str, list[str]]] = []
        self._cur_entry_id = ""
        self._cur_entry_links: list[str] = []

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        attr_map = dict(attrs)
        elem_id = attr_map.get("id")
        if elem_id:
            self.ids.add(elem_id)

        if tag == "article" and "ref-entry" in (attr_map.get("class") or "").split():
            self.in_ref_entry = True
            self._cur_entry_id = elem_id or "<unnamed>"
            self._cur_entry_links = []

        if tag == "a":
            href = attr_map.get("href")
            if href:
                self.links.append(href)
                if self.in_ref_entry:
                    self._cur_entry_links.append(href)

        if tag == "img":
            src = attr_map.get("src")
            if src:
                self.images.append(src)

    def handle_endtag(self, tag: str) -> None:
        if tag == "article" and self.in_ref_entry:
            self.ref_entries.append((self._cur_entry_id, self._cur_entry_links))
            self.in_ref_entry = False


def expected_cli_subcommands() -> list[str]:
    src = CLI_MAIN.read_text(encoding="utf-8")
    m = re.search(r"enum Commands\s*\{(.*?)\n\}", src, re.S)
    if not m:
        return []
    variants = re.findall(r"^\s{4}([A-Z][A-Za-z0-9]+)\s*(?:\{|,)", m.group(1), re.M)
    # Convert PascalCase -> kebab-case to match clap subcommand names.
    kebab = [re.sub(r"(?<!^)(?=[A-Z])", "-", v).lower() for v in variants]
    return kebab


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--write-urls", action="store_true", help="Write docs/urls.txt from current site")
    ap.add_argument("--previous-urls", type=Path, default=None, help="Previous urls.txt for redirect check")
    args = ap.parse_args()

    html_files = sorted(SITE_DIR.glob("*.html"))
    if not html_files:
        print("FAIL: no HTML pages found in docs/site/", file=sys.stderr)
        return 1

    pages: dict[str, PageParser] = {}
    for p in html_files:
        parser = PageParser()
        parser.feed(p.read_text(encoding="utf-8"))
        pages[p.name] = parser

    errors: list[str] = []

    # 1 & 2. Internal links, anchors, and image assets
    for fname, parsed in pages.items():
        for href in parsed.links:
            if href.startswith(("http://", "https://", "mailto:")):
                continue
            if href.startswith("#"):
                target_file, frag = fname, href[1:]
            elif "#" in href:
                target_file, frag = href.split("#", 1)
            else:
                target_file, frag = href, ""

            if target_file not in pages:
                errors.append(f"{fname}: broken page link '{href}'")
                continue
            if frag and frag not in pages[target_file].ids:
                errors.append(f"{fname}: broken anchor '{href}' (missing id='{frag}' in {target_file})")

        for src in parsed.images:
            if src.startswith(("http://", "https://", "data:")):
                continue
            img_path = SITE_DIR / src
            if not img_path.is_file():
                errors.append(f"{fname}: missing image asset '{src}'")

    # 3. Cross-link check: every Reference entry links to Learn
    ref_page = pages.get("reference.html")
    if not ref_page:
        errors.append("missing reference.html")
    else:
        for entry_id, entry_links in ref_page.ref_entries:
            if not any(lnk.startswith("learn.html#") for lnk in entry_links):
                errors.append(f"reference.html#{entry_id}: Reference entry has no link to learn.html#<concept>")

        # 4. CLI subcommand coverage check
        for sub in expected_cli_subcommands():
            expected_id = f"ref-cli-{sub}"
            if expected_id not in ref_page.ids:
                errors.append(f"CLI subcommand '{sub}' lacks Reference entry id='{expected_id}'")

    # 5. URL list & redirect check
    published_urls: list[str] = []
    for fname, parsed in sorted(pages.items()):
        published_urls.append(fname)
        for anchor in sorted(parsed.ids):
            published_urls.append(f"{fname}#{anchor}")

    if args.write_urls:
        URLS_PATH.write_text("\n".join(published_urls) + "\n", encoding="utf-8")
        print(f"Wrote {len(published_urls)} URLs to {URLS_PATH}")
    else:
        prev_file = args.previous_urls or (URLS_PATH if URLS_PATH.is_file() else None)
        if prev_file and prev_file.is_file():
            prev_urls = {line.strip() for line in prev_file.read_text(encoding="utf-8").splitlines() if line.strip()}
            curr_set = set(published_urls)
            dropped = sorted(prev_urls - curr_set)
            for d in dropped:
                errors.append(f"URL removed without redirect/alias: {d}")

    if errors:
        print("FAIL: perfect-docs checks found violations:", file=sys.stderr)
        for e in errors:
            print(f"  - {e}", file=sys.stderr)
        return 1

    print(
        f"PASS: perfect-docs verified {len(pages)} pages, {len(published_urls)} URLs/anchors, "
        f"{len(ref_page.ref_entries) if ref_page else 0} Reference entries, and all CLI subcommands."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
