"""Check the published anchors, public interface coverage, and shell examples."""

import argparse
from collections import Counter
from contextlib import contextmanager
from html.parser import HTMLParser
import json
import os
from pathlib import Path
import re
import shlex
import socket
import subprocess
from tempfile import TemporaryDirectory
import time
from urllib.error import URLError
from urllib.parse import unquote, urlsplit
from urllib.request import urlopen


ROOT = Path(__file__).resolve().parents[1]
SITE = ROOT / "docs"
CARGO_RUN = "cargo run --locked --release -p society --"


def require(condition, message):
    if not condition:
        raise SystemExit(message)


class Docs(HTMLParser):
    def __init__(self):
        super().__init__()
        self.ids = set()
        self.links = []
        self.examples = []
        self.entries = Counter()
        self.entry_ids = {}
        self.entry_links = {}
        self.inline_code = []
        self.section_ids = {}
        self.section = None
        self.entry = None
        self.link = None
        self.example = None
        self.code = None

    def handle_starttag(self, tag, attributes):
        attrs = dict(attributes)
        if tag == "section":
            self.section = attrs.get("data-section")
        if anchor := attrs.get("id"):
            require(anchor not in self.ids, f"Duplicate anchor #{anchor}")
            self.ids.add(anchor)
            self.section_ids[anchor] = self.section
        if tag == "article" and "data-kind" in attrs:
            self.entry = (attrs["data-kind"], attrs["data-name"])
            require("id" in attrs, f"Missing anchor for {self.entry}")
            self.entries[self.entry] += 1
            self.entry_ids[self.entry] = attrs["id"]
            self.entry_links[self.entry] = []
        if tag == "a" and "href" in attrs:
            self.link = attrs["href"]
            self.links.append(self.link)
            if self.entry:
                self.entry_links[self.entry].append(self.link)
        if tag in {"img", "link"}:
            self.links.append(attrs["src" if tag == "img" else "href"])
        if tag == "pre" and attrs.get("data-example") == "shell":
            self.example = (attrs.get("data-run"), [])
        if tag == "code" and not self.example and self.section in {"quick", "learn", "guides"}:
            self.code = (self.link, [])

    def handle_data(self, data):
        if self.example:
            self.example[1].append(data)
        if self.code:
            self.code[1].append(data)

    def handle_endtag(self, tag):
        if tag == "pre" and self.example:
            name, content = self.example
            self.examples.append((name, "".join(content)))
            self.example = None
        if tag == "code" and self.code:
            link, content = self.code
            self.inline_code.append((link, "".join(content)))
            self.code = None
        if tag == "a":
            self.link = None
        if tag == "article":
            self.entry = None
        if tag == "section":
            self.section = None


def public_surface(binary):
    server = ROOT / "crates/server/src"
    help_text = subprocess.check_output([binary, "--help"], text=True)
    flags = re.findall(r"^ +(?:-h, )?(--[\w-]+)", help_text, re.MULTILINE)
    router = (server / "devserver/mod.rs").read_text()
    routes = re.findall(r'\.route\("([^"]+)",\s*(get|post)\(', router)
    persistence = (server / "persistence/mod.rs").read_text()
    env = re.search(r'const SAVE_PATH_ENV: &str = "([^"]+)";', persistence)[1]
    diagnostics = (server / "diagnostics/mod.rs").read_text()
    filters = diagnostics.split("pub struct Filter {", 1)[1].split("}", 1)[0]
    interventions = (server / "devserver/interventions.rs").read_text()
    return {
        "cli": set(flags),
        "route": {f"{method.upper()} {path}" for path, method in routes},
        "env": {env},
        "filter": set(re.findall(r"pub (\w+):", filters)),
        "intervention": set(re.findall(r'^        "(\w+)" =>', interventions, re.MULTILINE)),
    }


def check_links(docs, surface, previous_urls):
    manifest = set((SITE / "urls.txt").read_text().splitlines())
    pages = {"/" + str(page.parent.relative_to(SITE)) + "/"
             for page in SITE.rglob("index.html") if page.parent != SITE}
    published = {"/"} | pages | {f"/#{anchor}" for anchor in docs.ids}
    require(manifest == published,
            f"Update docs/urls.txt. Add {sorted(published - manifest)}, restore {sorted(manifest - published)}")
    if previous_urls:
        missing = set(previous_urls.read_text().splitlines()) - manifest
        require(not missing, f"Restore published anchors (aliases are accepted): {sorted(missing)}")
    for url in docs.links:
        target = urlsplit(url)
        if target.scheme or target.netloc:
            continue
        path = SITE / unquote(target.path)
        require(path.exists(), f"Broken local link: {url}")
        if target.fragment:
            require(unquote(target.fragment) in docs.ids, f"Broken anchor: {url}")

    expected = Counter((kind, name) for kind, names in surface.items() for name in names)
    require(all(surface.values()), "Public interface discovery returned an empty category")
    require(expected == docs.entries,
            f"Reference drift. Missing {list(expected - docs.entries)}, extra {list(docs.entries - expected)}")
    for entry, links in docs.entry_links.items():
        require(any(docs.section_ids.get(link[1:]) == "learn" for link in links if link.startswith("#")),
                f"Reference entry lacks a link to Learn: {entry}")
    targets = {}
    for (kind, name), anchor in docs.entry_ids.items():
        if kind != "intervention":
            targets.setdefault(name, set()).add(f"#{anchor}")
        if kind == "route":
            targets.setdefault(name.split()[1], set()).add(f"#{anchor}")
    for link, code in docs.inline_code:
        require(code not in targets or link in targets[code],
                f"Link the inline interface mention {code} to its reference")


@contextmanager
def headless(binary, folder, env):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    base = f"http://127.0.0.1:{port}"
    log_path = folder / "server.log"
    with log_path.open("w") as log, subprocess.Popen(
        [binary, "--headless", "--port", str(port)], cwd=folder, env=env,
        stdout=log, stderr=subprocess.STDOUT,
    ) as server:
        try:
            deadline = time.monotonic() + 15
            while server.poll() is None and time.monotonic() < deadline:
                try:
                    with urlopen(f"{base}/health", timeout=1):
                        break
                except URLError:
                    time.sleep(.05)
            else:
                raise SystemExit(f"Headless server did not start:\n{log_path.read_text()}")
            yield base
        finally:
            if server.poll() is None:
                server.terminate()
                try:
                    server.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    server.kill()
                    server.wait()


def decode_responses(output):
    decoder = json.JSONDecoder()
    responses = []
    while output := output.lstrip():
        value, end = decoder.raw_decode(output)
        responses.append(value)
        output = output[end:]
    return responses


def check_examples(docs, binary):
    examples = {}
    for name, script in docs.examples:
        subprocess.run(["bash", "-n"], input=script, text=True, check=True)
        if name:
            require(name not in examples, f"Duplicate example: {name}")
            examples[name] = script
    expected = {"first-turn", "first-batch", "ward-page", "evidence", "export"}
    require(examples.keys() == expected, f"Runtime example coverage changed: {examples.keys() ^ expected}")

    with TemporaryDirectory(prefix="society-docs-") as path:
        folder = Path(path)
        env = dict(os.environ, SOCIETY_SAVE_PATH=str(folder / "api.soc"),
                   TMPDIR=path, TOKIO_WORKER_THREADS="1")

        def run(name, base="http://127.0.0.1:8100"):
            script = examples[name].replace(CARGO_RUN, shlex.quote(str(binary)))
            script = script.replace("http://127.0.0.1:8100", base)
            return subprocess.check_output(
                ["bash", "-euc", script], cwd=folder, env=env, text=True, timeout=45,
            )

        with headless(binary, folder, env) as base:
            state, turn = decode_responses(run("first-turn", base))
            require(state["turn"] == 0 and turn["turns"] == turn["turn"] == 1 and turn["saved"],
                    "Quick start did not save one turn")
            (wards,) = decode_responses(run("ward-page", base))
            require(wards.keys() >= {"wards", "total", "next_offset"}, "Ward page fields drifted")
            log, events, agent, diagnostics, replay = decode_responses(run("evidence", base))
            require(log["from_journal"] == 1 and "events" in events and "facts" in agent
                    and diagnostics["entries"] and replay["status"] == "baseline_matches",
                    "Turn investigation no longer returns the documented evidence")

        summary, save = run("first-batch").splitlines()
        batch = json.loads(summary)
        require(batch["population"] >= 10 and batch["completed_buildings"] >= 1
                and batch["start_turn"] == 0 and save == f"Save: {batch['save']}"
                and Path(batch["save"]).is_file(), "Batch did not save the documented milestone")
        export = Path(run("export").splitlines()[-1].removeprefix("Export: "))
        require(json.loads(export.read_text())["world"]["turn"] == 1,
                "Export does not contain the saved turn")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--previous-urls", type=Path)
    args = parser.parse_args()
    docs = Docs()
    docs.feed((SITE / "index.html").read_text())
    docs.close()
    binary = args.binary.resolve(strict=True)
    check_links(docs, public_surface(binary), args.previous_urls)
    check_examples(docs, binary)
    print(f"Verified {len(docs.entries)} reference entries, {len(docs.ids)} anchors, "
          f"and {len(docs.examples)} shell examples (five end to end).")


if __name__ == "__main__":
    main()
