import argparse
from datetime import date
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
CHANGELOG = ROOT / "CHANGELOG.md"
REPO = "https://github.com/cozyGarage/BookiE"
UNRELEASED = "## [Unreleased]"
FRAGMENTS = ROOT / "changelog.d"


CATEGORIES = ("Added", "Changed", "Deprecated", "Removed", "Fixed", "Security")
MAX_NOTE = 300


def validate_date(value):
    if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", value):
        raise SystemExit("date must be YYYY-MM-DD")
    try:
        date.fromisoformat(value)
    except ValueError as error:
        raise SystemExit("date must be a real calendar date") from error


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


def section(text, version):
    heading = re.search(rf"(?m)^## \[{re.escape(version)}\](?: - ([^\n]*))?\n", text)
    if heading is None:
        raise SystemExit(f"CHANGELOG.md has no section for {version}")
    if heading.group(1) is None:
        raise SystemExit(f"CHANGELOG.md section for {version} has no release date")
    validate_date(heading.group(1))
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
    validate_date(date)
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


def main(argv=None):
    parser = argparse.ArgumentParser(description="Release notes from changelog.d fragments and CHANGELOG.md.")
    commands = parser.add_subparsers(dest="command", required=True)
    notes = commands.add_parser("notes", help="print the body of one version's section")
    notes.add_argument("version")
    tag = commands.add_parser("tag", help="print the release tag for this version")
    tag.add_argument("version")
    cutting = commands.add_parser("cut", help="move Unreleased entries under a new version heading")
    cutting.add_argument("version")
    cutting.add_argument("date")
    commands.add_parser("fragments", help="validate the changelog.d fragments")
    releasing = commands.add_parser("release", help="move the changelog.d fragments into CHANGELOG.md under a new version and delete them")
    releasing.add_argument("version")
    releasing.add_argument("date")
    args = parser.parse_args(argv)
    if args.command == "tag":
        print(release_tag(args.version))
        return
    if args.command in ("fragments", "release"):
        grouped, errors = read_fragments(FRAGMENTS)
        if errors:
            raise SystemExit("changelog.d check failed:\n" + "\n".join(errors))
        if args.command == "release":
            CHANGELOG.write_text(cut_fragments(CHANGELOG.read_text(), args.version, args.date, grouped))
            for path in FRAGMENTS.glob("*.*.md"):
                if path.name != "README.md":
                    path.unlink()
        return
    text = CHANGELOG.read_text()
    if args.command == "notes":
        sys.stdout.write(section(text, args.version))
        return
    CHANGELOG.write_text(cut(text, args.version, args.date))


if __name__ == "__main__":
    main()
