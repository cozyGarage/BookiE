import argparse
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
CHANGELOG = ROOT / "CHANGELOG.md"
REPO = "https://github.com/cozyGarage/BookiE"
UNRELEASED = "## [Unreleased]"
FRAGMENTS = ROOT / "changelog.d"


CATEGORIES = ("Added", "Changed", "Deprecated", "Removed", "Fixed", "Security")
TRAILER = re.compile(r"(?m)^Release-Note:[ \t]*(.*?)[ \t]*$")
PULL_NUMBER = re.compile(r"\(#(\d+)\)\s*$")
MAX_NOTE = 300


def note_values(message):
    """The text after each `Release-Note:` marker. A note continues over the following lines of its paragraph,
    so a body wrapped at 72 columns keeps its whole sentence."""
    if not TRAILER.search(message):
        message = re.sub(r"\\n(?=Release-Note:)", "\n", message)
    values, current = [], None
    for line in message.splitlines():
        match = TRAILER.match(line)
        if match:
            if current is not None:
                values.append(" ".join(current))
            current = [match.group(1)]
        elif current is not None and line.strip() and not line.lstrip().startswith(("#", "```", "Release-Note:")):
            current.append(line.strip())
        elif current is not None:
            values.append(" ".join(current))
            current = None
    if current is not None:
        values.append(" ".join(current))
    return values


def parse_notes(message):
    """Return (entries, errors) for the Release-Note trailers of a commit or PR body."""
    values = note_values(message)
    if not values:
        return [], ["no Release-Note line: add `Release-Note: <Category>: <text>` or `Release-Note: none`"]
    entries, errors = [], []
    has_none = any(value.lower() == "none" for value in values)
    for value in values:
        if value.lower() == "none":
            continue
        category, _, text = value.partition(":")
        text = text.strip()
        if category not in CATEGORIES:
            errors.append(f"unknown category {category!r}; use one of {', '.join(CATEGORIES)}")
        elif not text:
            errors.append(f"empty {category} note")
        elif len(text) > MAX_NOTE:
            errors.append(f"{category} note is longer than {MAX_NOTE} characters")
        else:
            entries.append((category, text))
    if has_none and (entries or len(values) > 1):
        errors.append("`Release-Note: none` cannot be combined with other notes")
    return entries, errors


def assemble(commits, allow_missing=False):
    """Group the notes of (subject, message) pairs under Keep a Changelog headings."""
    grouped = {category: [] for category in CATEGORIES}
    problems = []
    for subject, message in commits:
        pull = PULL_NUMBER.search(subject)
        if subject.startswith("Merge ") or (pull is None and not note_values(message)):
            continue  # only a pull request merge must carry a note; a direct push may add one
        entries, errors = parse_notes(message)
        if errors:
            problems.append(f"{subject}: {errors[0]}")
            continue
        suffix = f" (#{pull.group(1)})" if pull else ""
        for category, text in entries:
            grouped[category].append(text + suffix)
    if problems and not allow_missing:
        raise SystemExit("release notes incomplete:\n" + "\n".join(problems))
    parts = []
    for category in CATEGORIES:
        if grouped[category]:
            parts.append(f"### {category}\n\n" + "\n".join(f"- {line}" for line in grouped[category]))
    if not parts:
        raise SystemExit("no release notes in the selected range")
    return "\n\n".join(parts) + "\n"


def read_fragments(directory):
    """Return (grouped entries, errors) for `<slug>.<category>.md` files; README.md is documentation."""
    grouped = {category: [] for category in CATEGORIES}
    errors = []
    for path in sorted(Path(directory).iterdir()):
        if path.name in ("README.md", ".gitkeep"):
            continue
        slug, _, rest = path.name.partition(".")
        category, _, extension = rest.rpartition(".")
        if not slug or extension != "md" or category.capitalize() not in CATEGORIES or category != category.lower():
            errors.append(f"{path.name}: name it <slug>.<category>.md with a category of "
                          + ", ".join(c.lower() for c in CATEGORIES))
            continue
        lines = [line.strip() for line in path.read_text().splitlines() if line.strip()]
        if len(lines) != 1:
            errors.append(f"{path.name}: write exactly one line of user impact")
        elif len(lines[0]) > MAX_NOTE:
            errors.append(f"{path.name}: longer than {MAX_NOTE} characters")
        else:
            grouped[category.capitalize()].append(lines[0])
    return grouped, errors


def render_fragments(grouped):
    parts = [f"### {category}\n\n" + "\n".join(f"- {line}" for line in grouped[category]) for category in CATEGORIES if grouped[category]]
    return "\n\n".join(parts) + "\n"


def cut_fragments(text, version, date, grouped):
    if not any(grouped.values()):
        raise SystemExit("changelog.d has no fragments to release")
    text = cut(text, version, date)
    heading = re.search(rf"(?m)^## \[{re.escape(version)}\][^\n]*\n", text)
    return text[:heading.end()] + "\n" + render_fragments(grouped) + text[heading.end():]


def commits_between(since, until):
    log = subprocess.run(
        ["git", "log", "--reverse", "--format=%s%x1f%B%x1e", f"{since}..{until}"],
        cwd=ROOT, check=True, capture_output=True, text=True,
    ).stdout
    pairs = []
    for record in log.split("\x1e"):
        if record.strip():
            subject, _, message = record.strip("\n").partition("\x1f")
            pairs.append((subject, message))
    return pairs


def section(text, version):
    heading = re.search(rf"(?m)^## \[{re.escape(version)}\][^\n]*\n", text)
    if heading is None:
        raise SystemExit(f"CHANGELOG.md has no section for {version}")
    following = re.search(r"(?m)^## ", text[heading.end():])
    end = heading.end() + following.start() if following else len(text)
    body = text[heading.end():end].strip()
    if not body:
        raise SystemExit(f"the {version} section of CHANGELOG.md is empty")
    return body + "\n"


def release_tag(version):
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        raise SystemExit("a release version must have the form X.Y.Z")
    prefix = "linux-v" if tuple(map(int, version.split("."))) < (0, 3, 0) else "v"
    return f"{prefix}{version}"


def cut(text, version, date):
    if re.search(rf"(?m)^## \[{re.escape(version)}\]", text):
        raise SystemExit(f"CHANGELOG.md already has a section for {version}")
    if UNRELEASED not in text:
        raise SystemExit("CHANGELOG.md has no Unreleased section")
    text = text.replace(UNRELEASED, f"{UNRELEASED}\n\n## [{version}] - {date}", 1)
    tag = release_tag(version)
    text = re.sub(r"(?m)^\[Unreleased\]: .*$", f"[Unreleased]: {REPO}/compare/{tag}...main", text)
    version_link = f"[{version}]: {REPO}/releases/tag/{tag}"
    version_link_pattern = rf"(?m)^\[{re.escape(version)}\]: .*$"
    if re.search(version_link_pattern, text):
        return re.sub(version_link_pattern, version_link, text)
    return text.rstrip() + f"\n{version_link}\n"


def main():
    parser = argparse.ArgumentParser(description="Release notes from changelog.d fragments and CHANGELOG.md.")
    commands = parser.add_subparsers(dest="command", required=True)
    notes = commands.add_parser("notes", help="print the body of one version's section")
    notes.add_argument("version")
    tag = commands.add_parser("tag", help="print the release tag for this version")
    tag.add_argument("version")
    cutting = commands.add_parser("cut", help="move Unreleased entries under a new version heading")
    cutting.add_argument("version")
    cutting.add_argument("date")
    checking = commands.add_parser("check", help="validate the Release-Note lines of a PR body or commit message")
    checking.add_argument("file", nargs="?", default="-", help="path, or - for standard input")
    fragments = commands.add_parser("fragments", help="validate the changelog.d fragments")
    releasing = commands.add_parser("release", help="move the changelog.d fragments into CHANGELOG.md under a new version and delete them")
    releasing.add_argument("version")
    releasing.add_argument("date")
    trailers = commands.add_parser("trailers", help="print only the validated Release-Note lines of a PR body, for `gh pr merge --body-file`")
    trailers.add_argument("file", nargs="?", default="-", help="path, or - for standard input")
    assembling = commands.add_parser("assemble", help="build release notes from Release-Note trailers in a commit range")
    assembling.add_argument("--since", required=True, help="exclusive start revision, normally the previous tag")
    assembling.add_argument("--until", default="HEAD")
    assembling.add_argument("--allow-missing", action="store_true", help="skip commits without a Release-Note line")
    args = parser.parse_args()
    if args.command == "tag":
        print(release_tag(args.version))
        return
    if args.command == "check":
        body = sys.stdin.read() if args.file == "-" else Path(args.file).read_text()
        _, errors = parse_notes(body)
        if errors:
            raise SystemExit("Release-Note check failed: " + "; ".join(errors))
        return
    if args.command in ("fragments", "release"):
        grouped, errors = read_fragments(FRAGMENTS)
        if errors:
            raise SystemExit("changelog.d check failed:\n" + "\n".join(errors))
        if args.command == "release":
            if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", args.date):
                raise SystemExit("date must be YYYY-MM-DD")
            CHANGELOG.write_text(cut_fragments(CHANGELOG.read_text(), args.version, args.date, grouped))
            for path in FRAGMENTS.glob("*.*.md"):
                if path.name != "README.md":
                    path.unlink()
        return
    if args.command == "trailers":
        body = sys.stdin.read() if args.file == "-" else Path(args.file).read_text()
        _, errors = parse_notes(body)
        if errors:
            raise SystemExit("Release-Note check failed: " + "; ".join(errors))
        sys.stdout.write("\n".join(f"Release-Note: {value}" for value in note_values(body)) + "\n")
        return
    if args.command == "assemble":
        sys.stdout.write(assemble(commits_between(args.since, args.until), args.allow_missing))
        return
    text = CHANGELOG.read_text()
    if args.command == "notes":
        sys.stdout.write(section(text, args.version))
        return
    if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", args.date):
        raise SystemExit("date must be YYYY-MM-DD")
    CHANGELOG.write_text(cut(text, args.version, args.date))


if __name__ == "__main__":
    main()
