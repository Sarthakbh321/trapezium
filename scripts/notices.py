"""Write THIRD_PARTY_LICENSES.txt: the licences of everything our packages contain.

    pnpm notices            # write the file
    pnpm notices --check    # fail if it's out of date (CI)
    pnpm notices --pin      # after editing licenses/components.json: record the files' hashes

It covers four kinds of software:

- The Rust crates compiled into the worker and the two bindings, from cargo-about
  (``cargo install --locked cargo-about --features cli``).
- The npm packages bundled into the Node API layer (``packages/node-api``).
- V8 and Pyodide, with the libraries built into them. Their downloads carry no licence files, so
  ``licenses/components.json`` lists each one with a pinned URL and hash.
- The Rust crates inside V8, also listed there.

A new V8, Pyodide or Rust version fails the run until someone reviews that list. Downloads are kept
in ``target/licenses``.
"""

from __future__ import annotations

import base64
import hashlib
import json
import re
import subprocess
import sys
import tarfile
import time
import urllib.error
import urllib.request
from collections.abc import Iterable
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))

from lib import ui

ROOT = Path(__file__).resolve().parent.parent
COMPONENTS = ROOT / "licenses" / "components.json"
OUTPUT = ROOT / "THIRD_PARTY_LICENSES.txt"
CACHE = ROOT / "target" / "licenses"
#: What a package ships that contains Rust code.
CRATES = ("crates/worker", "bindings/python", "bindings/node")
LICENCE_FILE = re.compile(r"(LICEN[CS]E|COPYING|COPYRIGHT|NOTICE|UNLICENSE)", re.IGNORECASE)
RULE = "=" * 80


@dataclass
class Entry:
    name: str
    version: str
    license: str
    url: str
    texts: list[str] = field(default_factory=list[str])


def download(url: str, sha256: str, *, pin: bool) -> bytes:
    """The file at ``url``, from the cache or the network, checked against its pinned hash."""
    cached = CACHE / hashlib.sha256(url.encode()).hexdigest()
    if cached.is_file():
        data = cached.read_bytes()
        if pin or hashlib.sha256(data).hexdigest() == sha256:
            return data
    for attempt in range(1, 5):
        try:
            request = urllib.request.Request(url, headers={"User-Agent": "license-fetch"})
            with urllib.request.urlopen(request, timeout=60) as response:
                data = response.read()
            break
        except (urllib.error.URLError, TimeoutError) as e:
            if attempt == 4 or (isinstance(e, urllib.error.HTTPError) and e.code == 404):
                ui.die(f"GET {url}: {e}")
            time.sleep(2**attempt)
    else:
        raise AssertionError("unreachable")
    if not pin and hashlib.sha256(data).hexdigest() != sha256:
        ui.die(f"{url} doesn't match its pinned hash")
    CACHE.mkdir(parents=True, exist_ok=True)
    cached.write_bytes(data)
    return data


def decode(data: bytes) -> str:
    text = data.decode("utf-8", errors="replace").replace("\r\n", "\n").replace("\f", "\n")
    return "\n".join(line.rstrip() for line in text.strip("\n").split("\n"))


def component_text(file: dict[str, str], header: bool, pin: bool) -> str:
    data = download(file["url"], file["sha256"], pin=pin)
    if pin:
        file["sha256"] = hashlib.sha256(data).hexdigest()
    if file["url"].endswith("?format=TEXT"):  # Gitiles serves files as base64
        data = base64.b64decode(data)
    text = decode(data)
    if header:  # the licence is the source file's first comment
        comment = re.search(r"/\*.*?\*/", text, re.DOTALL)
        if comment is None:
            ui.die(f"{file['url']} has no licence comment")
        return comment[0]
    return text


def licence_files(directory: Path) -> list[str]:
    """The licence and notice files at the top of a package.

    A package that offers the GPL as one of several licences is used under another one, and
    cargo-deny rejects GPL-only crates (deny.toml), so the GPL's text is left out.
    """
    files = [p for p in directory.iterdir() if p.is_file() and LICENCE_FILE.match(p.name)]
    texts = [decode(p.read_bytes()) for p in sorted(files)]
    return [t for t in texts if not t.lstrip().startswith("GNU GENERAL PUBLIC LICENSE")]


def rust_crates() -> list[Entry]:
    found: dict[tuple[str, str], Entry] = {}
    directories: dict[tuple[str, str], Path] = {}
    generic: dict[tuple[str, str], list[str]] = {}
    for crate in CRATES:
        command = ["cargo", "about", "generate", "--locked", "--offline", "--fail"]
        command += ["--format", "json", "-c", "licenses/about.toml", "-m", f"{crate}/Cargo.toml"]
        done = subprocess.run(command, cwd=ROOT, capture_output=True, text=True)
        if done.returncode != 0:
            ui.die(f"`cargo about` failed for {crate}:\n{done.stderr}")
        report: dict[str, Any] = json.loads(done.stdout)
        for item in report["crates"]:
            package = item["package"]
            key = (package["name"], package["version"])
            directories[key] = Path(package["manifest_path"]).parent
            url = package["repository"] or f"https://crates.io/crates/{package['name']}"
            found[key] = Entry(*key, item["license"], url)
        for licence in report["licenses"]:
            for user in licence["used_by"]:
                key = (user["crate"]["name"], user["crate"]["version"])
                text = decode(licence["text"].encode())
                if licence["source_path"]:
                    # Includes files deeper in the crate, such as a bundled C library's.
                    found[key].texts.append(text)
                else:
                    listed: list[str] = user["crate"].get("authors") or []
                    authors = ", ".join(re.sub(r"\s*<[^>]*>", "", a) for a in listed)
                    holder = f"Copyright (c) {authors or f'the {key[0]} authors'}"
                    blank = re.compile(r"^Copyright \(c\) <year> <[^>]+>\.?$", re.MULTILINE)
                    if blank.search(text):
                        text = blank.sub(lambda _, line=holder: line, text)
                    else:
                        text = f"{holder}\n\n{text}"
                    generic.setdefault(key, []).append(text)
    for key, entry in found.items():
        entry.texts += licence_files(directories[key])
        # The crate has no licence file: the standard text, with the authors it names.
        entry.texts = entry.texts or generic.get(key, [])
    return list(found.values())


def npm_packages() -> list[Entry]:
    """The packages the bundle's own header lists (``packages/node-api/build.mjs``)."""
    bundle = (ROOT / "crates/engine/js/generated/node-api.js").read_text()
    listed = re.findall(r"^//\s+(@?[^\s@]+)@(\S+) \((.+)\)$", bundle, re.MULTILINE)
    if not listed:
        ui.die("the Node API bundle lists no packages")
    entries: list[Entry] = []
    for name, version, licence in listed:
        store = f"{name.replace('/', '+')}@{version}*/node_modules/{name}"
        directory = next((ROOT / "node_modules" / ".pnpm").glob(store), None)
        if directory is None:
            ui.die(f"{name}@{version} isn't installed: run `pnpm install`")
        url = f"https://www.npmjs.com/package/{name}/v/{version}"
        entries.append(Entry(name, version, licence, url, licence_files(directory)))
    return entries


def v8_crates(crates: Iterable[dict[str, str]], pin: bool) -> list[Entry]:
    entries: list[Entry] = []
    for crate in crates:
        name, version = crate["name"], crate["version"]
        url = f"https://static.crates.io/crates/{name}/{name}-{version}.crate"
        data = download(url, crate["sha256"], pin=pin)
        if pin:
            crate["sha256"] = hashlib.sha256(data).hexdigest()
        texts: list[str] = []
        licence = ""
        path = CACHE / hashlib.sha256(url.encode()).hexdigest()
        with tarfile.open(path, "r:gz") as archive:
            for member in sorted(archive.getmembers(), key=lambda m: m.name):
                parts = member.name.split("/")
                file = archive.extractfile(member) if len(parts) == 2 else None
                if file is None:
                    continue
                if LICENCE_FILE.match(parts[1]):
                    texts.append(decode(file.read()))
                elif parts[1] == "Cargo.toml":
                    declared = re.search(r'^license = "(.+)"', file.read().decode(), re.MULTILINE)
                    licence = declared[1] if declared else ""
        entries.append(Entry(name, version, licence, f"https://crates.io/crates/{name}", texts))
    return entries


def check_versions(components: dict[str, Any]) -> None:
    """The list is written for exact versions of what it describes."""
    lock = (ROOT / "Cargo.lock").read_text()
    core = (ROOT / "crates/core/src/sandbox.rs").read_text()
    toolchain = (ROOT / "rust-toolchain.toml").read_text()
    used = {
        "v8": re.search(r'name = "v8"\nversion = "([^"]+)"', lock),
        "pyodide": re.search(r'PYODIDE_VERSION: &str = "([^"]+)"', core),
        "rust": re.search(r'channel = "([^"]+)"', toolchain),
    }
    for name, match in used.items():
        version = match[1] if match else "unknown"
        if version != components[name]:
            ui.die(
                f"licenses/components.json describes {name} {components[name]}, and the repo uses "
                f"{version}. Review what the new version contains, then update the file"
            )


def render(sections: list[tuple[str, list[Entry]]]) -> str:
    numbers: dict[str, int] = {}
    texts: list[str] = []
    out = [
        "THIRD-PARTY SOFTWARE IN TRAPEZIUM",
        "",
        "Trapezium is licensed under Apache-2.0 (see LICENSE). Its packages also contain the",
        "software listed here, each under its own licence. The numbers refer to the licence texts",
        "in the second half of this file.",
        "",
        "Some of it is under the Mozilla Public License 2.0. Trapezium uses that software",
        "unmodified, and its source code is available at the address listed with it.",
        "",
        "Generated by scripts/notices.py. Don't edit it by hand.",
    ]
    for title, entries in sections:
        out += ["", RULE, title, RULE, ""]
        for entry in sorted(entries, key=lambda e: (e.name.lower(), e.version)):
            references: list[int] = []
            for text in entry.texts:
                # The same licence often differs in wrapping, punctuation or http against https.
                key = " ".join(re.findall(r"\w+", text.lower().replace("https://", "http://")))
                if key not in numbers:
                    numbers[key] = len(numbers) + 1
                    texts.append(text)
                if numbers[key] not in references:
                    references.append(numbers[key])
            shown = ", ".join(f"[{n}]" for n in sorted(references)) or "(no text required)"
            out.append(f"{entry.name} {entry.version}: {entry.license} {shown}")
            out.append(f"    {entry.url}")
    out += ["", RULE, "Licence texts", RULE]
    for number, text in enumerate(texts, 1):
        out += ["", "-" * 80, f"[{number}]", "-" * 80, "", text]
    return "\n".join(out) + "\n"


def main() -> None:
    arguments = set(sys.argv[1:])
    if arguments - {"--check", "--pin"}:
        ui.die("usage: pnpm notices [--check | --pin]")
    pin = "--pin" in arguments
    ui.heading("Third-party licences")
    components: dict[str, Any] = json.loads(COMPONENTS.read_text())
    check_versions(components)

    sections = [
        ("Rust crates", rust_crates()),
        ("npm packages, in the Node API layer", npm_packages()),
    ]
    for section in components["sections"]:
        entries: list[Entry] = []
        for c in section["components"]:
            texts = [component_text(f, c.get("header", False), pin) for f in c["files"]]
            entries.append(Entry(c["name"], c["version"], c["license"], c["url"], texts))
        sections.append((section["title"], entries))
    sections.append(("Rust crates built into V8", v8_crates(components["v8_crates"], pin)))

    missing = [
        f"{e.name} {e.version}"
        for _, entries in sections
        for e in entries
        if not e.texts and e.license != "public domain"
    ]
    if missing:
        ui.die(f"no licence text for {', '.join(missing)}")
    if pin:
        COMPONENTS.write_text(json.dumps(components, indent=2) + "\n")

    text = render(sections)
    counts = [[title, str(len(entries))] for title, entries in sections]
    ui.table([["Section", "Packages"], *counts], right=[1])
    if "--check" in arguments:
        if not OUTPUT.is_file() or OUTPUT.read_text() != text:
            ui.die(f"{OUTPUT.name} is out of date: run `pnpm notices`")
        ui.ok(f"{OUTPUT.name} is up to date")
        return
    OUTPUT.write_text(text)
    ui.ok(f"{OUTPUT.name} ({len(text.encode()) / 1e3:.0f} kB)")


if __name__ == "__main__":
    main()
