#!/usr/bin/env python3
"""Ratchet UI patterns that docs/ui-design.md says to stop growing (GPUI; GTK tree while it remains).

Counted per file outside test code: `thread_local!` (UI state is passed in), a margin or spacing number written as a
literal instead of a `ui::spacing` constant, a hand-built `ToolbarView::new()` (use `dialog_shell` for dialogs), and GPUI
`Button::new()` calls outside the shared surfaces module, and GPUI `.on_click(` builder chains with no accessible name
(no labelled shared part such as `icon_button`, and no `aria_label`, `accessibility_label` or `label`), and a GPUI failure
written only to the status line with no notice within three lines (docs/ui-design.md: failures reach the notification centre).
GPUI production code also uses the shared app-services runtime instead of constructing a Tokio runtime.
Baselines are in baselines/ui-pattern-baselines.txt; lower a count when you remove one, never raise it.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BASELINE = ROOT / "baselines/ui-pattern-baselines.txt"
SCAN = ("apps/linux/app/src", "apps/gpui/src")
GPUI_PX = re.compile(r"\bpx\(\s*(\d+(?:\.\d*)?)")
NAMES = r"(?:margin_top|margin_bottom|margin_start|margin_end|spacing|child_spacing|line_spacing|column_spacing|row_spacing)"
SPACING = re.compile(rf"\b(?:set_)?{NAMES}(?:\((\d+)\)|: (\d+),)|Box::new\(gtk::Orientation::\w+, (\d+)\)")
RAW_COLOUR = re.compile(r"\brgba?\(0x|\bhsla\(")
TEXT_SIZE_CLASS = re.compile(r"\.text_(?:xs|sm)\(\)")
EMPTY_LABEL = re.compile(r"\b(?:ghost|button|primary_button)\([^)]*,\s*\"\"")
SHADOW = re.compile(r"\.shadow_(?:sm|md|lg|xl|2xl)\(\)")
NAMED = re.compile(
    r"\b(?:icon_button|compact_icon_button|toggle_icon_button|menu_button|select_button|button|compact_button"
    r"|unavailable_button|segment|picker_chip|item|destructive_item|PopupMenuItem::new)\(|\.(?:aria_label|accessibility_label|label)\("
)
TOKIO_RUNTIME_NEW = re.compile(r"\b(?:Runtime\s*::\s*new|Builder\s*::\s*new_(?:current_thread|multi_thread))\s*\(")
CHAIN_LIMIT = 40
RAW_COLOUR_ALLOWED = {"type_colors.rs"}
SHADOW_ALLOWED = {"surfaces.rs"}
INFO_ALLOWED = {"surfaces.rs", "ui_theme.rs"}
PATTERNS = {
    "thread_local": lambda line: "thread_local!" in line,
    "literal-spacing": lambda line: any(int(a or b or c) != 0 for a, b, c in SPACING.findall(line)),
    "hand-built-toolbar": lambda line: "ToolbarView::new()" in line,
    "gpui-literal-px": lambda line: any(float(number) != 0 for number in GPUI_PX.findall(line)),
}
RAW_COUNT = re.compile(
    r"\(s\)|\{[^}]*\} (?:rows|tables|messages|columns|statements|files|changes|items)\b"
)
COUNT_HELPERS = ("count_noun(", "plural(")
GPUI_PATTERNS = {
    "gpui-raw-count": lambda line, name: bool(RAW_COUNT.search(line)) and not any(h in line for h in COUNT_HELPERS),
    "gpui-button-new": lambda line, name: "Button::new(" in line,
    "gpui-raw-colour": lambda line, name: name not in RAW_COLOUR_ALLOWED and bool(RAW_COLOUR.search(line)),
    "gpui-text-size-class": lambda line, name: len(TEXT_SIZE_CLASS.findall(line)),
    "gpui-empty-label": lambda line, name: bool(EMPTY_LABEL.search(line)),
    "gpui-info-colour": lambda line, name: name not in INFO_ALLOWED and "theme.info" in line,
    "gpui-shadow": lambda line, name: name not in SHADOW_ALLOWED and bool(SHADOW.search(line)),
    "gpui-block-on": lambda line, name: "block_on(" in line and not line.lstrip().startswith("use "),
}


def is_test_file(path: Path) -> bool:
    return (
        path.name.endswith("_tests.rs")
        or path.name == "tests.rs"
        or "tests" in path.parts
        or path.name == "theme.rs" and "gpui" in path.parts
    )


def without_test_items(lines: list[str]) -> list[str]:
    kept = []
    skipping = False
    depth = 0
    opened = False
    for line in lines:
        if not skipping and line.strip().startswith("#[cfg(test)]"):
            skipping, depth, opened = True, 0, False
            continue
        if not skipping:
            kept.append(line)
            continue
        if not opened and line.strip().startswith("#["):
            continue
        depth += line.count("{") - line.count("}")
        opened = opened or "{" in line
        if (opened and depth <= 0) or (not opened and line.rstrip().endswith(";")):
            skipping = False
    return kept


def click_chain(lines: list[str], index: int) -> list[str]:
    chain = [lines[index]]
    unclosed = 0
    for line in reversed(lines[max(0, index - CHAIN_LIMIT) : index]):
        chain.append(line)
        unclosed += sum(line.count(close) - line.count(open) for open, close in ("()", "{}", "[]"))
        if unclosed <= 0 and not line.strip().startswith((".", ")", "}")):
            break
    return chain


def unnamed_clicks(lines: list[str]) -> int:
    return sum(
        1
        for index, line in enumerate(lines)
        if ".on_click(" in line and not any(NAMED.search(part) for part in click_chain(lines, index))
    )


STATUS_FAILURE = re.compile(
    r'\b(?:self|this)\.status = (?:(?:format!\()?"(?:Could not|Failed|Couldn)|error\.message\b)'
)
NOTICE = re.compile(r"notices\.push|push_notice|show_banner|report_failure")
NOTICE_WINDOW = 3


def status_only_failures(lines: list[str]) -> int:
    failures = 0
    for index, line in enumerate(lines):
        if not STATUS_FAILURE.search(line):
            continue
        for part in lines[index + 1 : index + NOTICE_WINDOW + 1]:
            if STATUS_FAILURE.search(part):
                failures += 1
                break
            if NOTICE.search(part):
                break
        else:
            failures += 1
    return failures


def count(path: Path) -> dict[str, int]:
    found: dict[str, int] = {}
    gpui = "gpui" in path.parts
    lines = without_test_items(path.read_text().splitlines())
    if gpui and (constructors := len(TOKIO_RUNTIME_NEW.findall("\n".join(lines)))):
        found["gpui-runtime-new"] = constructors
    if gpui and (unnamed := unnamed_clicks(lines)):
        found["gpui-unnamed-click"] = unnamed
    if gpui and (silent := status_only_failures(lines)):
        found["gpui-status-only-failure"] = silent
    for line in lines:
        for name, matches in PATTERNS.items():
            if matches(line):
                found[name] = found.get(name, 0) + 1
        if gpui:
            for name, matches in GPUI_PATTERNS.items():
                if name == "gpui-button-new" and path.resolve() == (ROOT / "apps/gpui/src/ui/surfaces.rs").resolve():
                    continue
                hits = int(matches(line, path.name))
                if hits:
                    found[name] = found.get(name, 0) + hits
    return found


def counts() -> dict[str, int]:
    found = {}
    for base in SCAN:
        for path in sorted((ROOT / base).rglob("*.rs")):
            if is_test_file(path):
                continue
            for name, number in count(path).items():
                found[f"{path.relative_to(ROOT)} {name}"] = number
    return found


def read_baseline() -> dict[str, int]:
    entries = {}
    for line in BASELINE.read_text().splitlines():
        if line and not line.startswith("#"):
            key, number = line.rsplit(" ", 1)
            entries[key] = int(number)
    return entries


def main() -> int:
    current = counts()
    if "--update" in sys.argv:
        header = [line for line in BASELINE.read_text().splitlines() if line.startswith("#")] if BASELINE.exists() else []
        BASELINE.write_text("\n".join([*header, *(f"{key} {number}" for key, number in current.items())]) + "\n")
        return 0
    baseline = read_baseline()
    problems = [
        f"{key}: {number} (baseline {baseline.get(key, 0)}); see docs/ui-design.md"
        for key, number in current.items()
        if number > baseline.get(key, 0)
    ]
    problems += [
        f"{key}: {current.get(key, 0)} (baseline {number}); lower the baseline with --update"
        for key, number in baseline.items()
        if current.get(key, 0) < number
    ]
    for problem in problems:
        print(f"error: {problem}", file=sys.stderr)
    if problems:
        return 1
    print(f"ui patterns: ok ({sum(current.values())} in {len(current)} places)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
