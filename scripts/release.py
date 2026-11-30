#!/usr/bin/env python3
"""Prepares a release: bumps the version, dates the changelog, commits and tags.

    python3 scripts/release.py 0.2.0            # or 0.2.0-beta.1 for a prerelease
    python3 scripts/release.py 0.2.0 --dry-run  # only show what would change

Then push the commit and the tag together, which starts .github/workflows/release.yml:

    git push --atomic origin main v0.2.0

Nothing is pushed by this script. See docs/releasing.md.
"""

import argparse
import datetime
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REPO_URL = "https://github.com/Breno-de-Angelo/guitar_virtual_amp"
SEMVER = re.compile(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(-[0-9A-Za-z.-]+)?$")
RELEASE_FILES = ("Cargo.toml", "Cargo.lock", "CHANGELOG.md")
WORKSPACE_VERSION = re.compile(r'(\[workspace\.package\][^\[]*?\nversion = ")([^"]+)(")', re.S)


def git(*args, check=True):
    return subprocess.run(["git", *args], cwd=ROOT, check=check, capture_output=True, text=True).stdout.strip()


def fail(message):
    sys.exit(f"release: {message}")


def version_key(version):
    """Orders versions like SemVer: a prerelease comes before its release."""
    m = SEMVER.match(version)
    pre = m.group(4)
    parts = [(0, int(p)) if p.isdigit() else (1, p) for p in pre[1:].split(".")] if pre else []
    return (int(m.group(1)), int(m.group(2)), int(m.group(3)), 0 if pre else 1, parts)


def current_version(cargo_toml):
    m = WORKSPACE_VERSION.search(cargo_toml)
    if not m:
        fail("no version in [workspace.package] of Cargo.toml")
    return m.group(2)


def date_changelog(text, version, previous_tag, today):
    """Moves the Unreleased entries under a new heading for `version` and
    updates the comparison links at the bottom."""
    heading = re.search(r"^## \[Unreleased\][^\n]*\n", text, re.M)
    if not heading:
        fail("CHANGELOG.md has no '## [Unreleased]' heading")
    rest = text[heading.end():]
    next_heading = re.search(r"^## \[|^\[Unreleased\]:", rest, re.M)
    entries = rest[: next_heading.start()] if next_heading else rest
    if not entries.strip():
        fail("CHANGELOG.md: nothing under [Unreleased]; write what changed first")
    text = text[: heading.end()] + f"\n## [{version}] - {today}\n" + rest
    links = re.compile(r"^\[Unreleased\]: .*$", re.M)
    unreleased = f"[Unreleased]: {REPO_URL}/compare/v{version}...HEAD"
    this = (
        f"[{version}]: {REPO_URL}/compare/{previous_tag}...v{version}"
        if previous_tag
        else f"[{version}]: {REPO_URL}/releases/tag/v{version}"
    )
    if links.search(text):
        text = links.sub(f"{unreleased}\n{this}", text, count=1)
    else:
        text = text.rstrip("\n") + f"\n\n{unreleased}\n{this}\n"
    return text


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("version", help="the new version, e.g. 0.2.0 or 0.2.0-beta.1 (a leading v is dropped)")
    parser.add_argument("--dry-run", action="store_true", help="check and show the changes, write nothing")
    args = parser.parse_args()
    version = args.version.removeprefix("v")
    tag = f"v{version}"
    if not SEMVER.match(version):
        fail(f"{version!r} isn't a SemVer version like 1.2.3 or 1.2.3-beta.1")

    if git("rev-parse", "--abbrev-ref", "HEAD") != "main":
        fail("releases are made from main; check it out first")
    # Only these files go into the release commit; other work in progress may stay.
    if git("status", "--porcelain", "--", *RELEASE_FILES) and not args.dry_run:
        fail(f"uncommitted changes in {', '.join(RELEASE_FILES)}; commit or stash them first")
    if git("diff", "--cached", "--name-only"):
        fail("there are staged changes; commit or unstage them first")
    if git("tag", "--list", tag):
        fail(f"tag {tag} already exists")
    if git("ls-remote", "--tags", "origin", f"refs/tags/{tag}", check=False):
        fail(f"tag {tag} already exists on origin")

    cargo_path = ROOT / "Cargo.toml"
    cargo = cargo_path.read_text()
    current = current_version(cargo)
    tags = [t for t in git("tag", "--list", "v*").split() if SEMVER.match(t[1:])]
    previous_tag = max(tags, key=lambda t: version_key(t[1:])) if tags else None
    if previous_tag and version_key(version) <= version_key(previous_tag[1:]):
        fail(f"{version} isn't newer than the last release {previous_tag}")
    if version_key(version) < version_key(current):
        fail(f"{version} is older than the version in Cargo.toml ({current})")

    changelog_path = ROOT / "CHANGELOG.md"
    today = datetime.date.today().isoformat()
    changelog = date_changelog(changelog_path.read_text(), version, previous_tag, today)
    cargo = WORKSPACE_VERSION.sub(lambda m: m.group(1) + version + m.group(3), cargo, count=1)

    print(f"{current} -> {version} (last release: {previous_tag or 'none'})")
    if args.dry_run:
        section = changelog.split(f"## [{version}]", 1)[1].split("\n## [", 1)[0]
        print(f"\nCHANGELOG.md section:\n## [{version}]{section}")
        print("dry run: nothing written")
        return

    cargo_path.write_text(cargo)
    changelog_path.write_text(changelog)
    # Records the new version of the workspace crates in Cargo.lock.
    subprocess.run(["cargo", "update", "--workspace", "--quiet"], cwd=ROOT, check=True)
    git("add", *RELEASE_FILES)
    git("commit", "--quiet", "-m", f"release: {tag}")
    git("tag", "--annotate", tag, "-m", f"Guitar Virtual Amp {version}")
    print(f"\nCommitted and tagged {tag}. Publish it with:\n\n    git push --atomic origin main {tag}\n")
    print(f"Undo before pushing with:  git tag -d {tag} && git reset --soft HEAD~1")


if __name__ == "__main__":
    main()
