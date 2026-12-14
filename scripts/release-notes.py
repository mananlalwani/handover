#!/usr/bin/env python3
"""Generate release notes from every commit since the prior version tag."""

import argparse
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parent.parent
REPOSITORY = "https://github.com/mananlalwani/handover"
VERSION = re.compile(r"v([0-9]+)\.([0-9]+)\.([0-9]+)")


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def generate(tag, revision="HEAD"):
    match = VERSION.fullmatch(tag)
    if match is None:
        raise ValueError("Expected a vX.Y.Z release tag")
    version = tuple(map(int, match.groups()))
    commit = git("rev-parse", "--verify", "--end-of-options", f"{revision}^{{commit}}")
    previous = [
        (tuple(map(int, candidate.groups())), name)
        for name in git("tag", "--merged", commit).splitlines()
        if (candidate := VERSION.fullmatch(name))
        and tuple(map(int, candidate.groups())) < version
    ]
    if previous:
        baseline = max(previous)[1]
        label = baseline
    else:
        # Older releases predate the main history rewrite. Only accept a
        # byte-identical snapshot on the first-parent line as a comparison base.
        trees = {}
        for line in git("log", "--first-parent", "--format=%H %T", commit).splitlines():
            sha, tree = line.split()
            trees[tree] = sha
        for name in git("tag", "--list", "v*", "--sort=-version:refname").splitlines():
            candidate = VERSION.fullmatch(name)
            if candidate and tuple(map(int, candidate.groups())) < version:
                tree = git("rev-parse", f"{name}^{{tree}}")
                if tree in trees:
                    baseline = trees[tree]
                    label = f"the {name} source snapshot"
                    break
        else:
            raise ValueError("No preceding release tag or matching release tree is reachable")
    body = f"# Handover {tag[1:]}"
    commits = git("log", "--reverse", "--format=%H%x09%s", f"{baseline}..{commit}").splitlines()
    if not commits:
        raise ValueError("No commits since the preceding release")
    lines = [body, "", f"## All commits since {label}", ""]
    for entry in commits:
        sha, _, subject = entry.partition("\t")
        subject = subject or "(no commit subject)"
        subject = re.sub(r"([\\`*_{}\[\]<>])", r"\\\1", subject)
        lines.append(f"- [{sha[:7]}]({REPOSITORY}/commit/{sha}) {subject}")
    lines += ["", f"[Full comparison]({REPOSITORY}/compare/{baseline}...{commit})", ""]
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tag")
    parser.add_argument("--revision", default="HEAD")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    notes = generate(args.tag, args.revision)
    if args.output:
        args.output.write_text(notes)
    else:
        print(notes, end="")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, subprocess.CalledProcessError) as error:
        raise SystemExit(str(error))
