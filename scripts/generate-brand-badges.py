#!/usr/bin/env python3
"""Generate modern SVG badges for BookiE supported database engines and core features."""

import argparse
from html import escape
from pathlib import Path

BADGES_DIR = Path(__file__).resolve().parent.parent / "docs" / "brand" / "badges"

# Brand palette:
# Ledger Green: #1F4F48, Deep Ink: #163D38, Night: #0E2421, Parchment: #F3EAD6, Linen: #FBF7EC, Sage: #9EAE9A, Brass: #C9A24B

ENGINES = [
    ("postgres", "PostgreSQL", "STABLE", "#336791", "#1F4F48", "#9EAE9A"),
    ("mysql", "MySQL", "STABLE", "#00758F", "#1F4F48", "#9EAE9A"),
    ("mariadb", "MariaDB", "STABLE", "#C09853", "#1F4F48", "#9EAE9A"),
    ("sqlite", "SQLite", "STABLE", "#003B57", "#1F4F48", "#9EAE9A"),
    ("mssql", "SQL Server", "STABLE", "#CC292B", "#1F4F48", "#9EAE9A"),
    ("clickhouse", "ClickHouse", "STABLE", "#FFCC01", "#1F4F48", "#9EAE9A"),
    ("duckdb", "DuckDB", "STABLE", "#FFF000", "#1F4F48", "#9EAE9A"),
    ("redis", "Redis", "STABLE", "#D82C20", "#1F4F48", "#9EAE9A"),
    ("mongodb", "MongoDB", "STABLE", "#47A248", "#1F4F48", "#9EAE9A"),
    ("cassandra", "Cassandra / ScyllaDB", "READ-ONLY", "#1470AF", "#163D38", "#C9A24B"),
    ("oracle", "Oracle Database", "READ-ONLY", "#F80000", "#163D38", "#C9A24B"),
]

FEATURES = [
    ("badge-gpui", "Native Desktop", "GPUI · Linux & macOS", "#1F4F48", "#C9A24B"),
    ("badge-policy", "PolicyGuard", "Zero-Account Gate", "#1F4F48", "#9EAE9A"),
    ("badge-keyring", "OS Keyring", "Secret Service & Keychain", "#1F4F48", "#9EAE9A"),
    ("badge-mcp", "AI Assistant", "MCP Ready", "#1F4F48", "#C9A24B"),
]


def make_engine_badge(slug, name, status, icon_accent, status_bg, status_text_color):
    name_len = len(name)
    status_len = len(status)
    name_px = name_len * 7.5
    status_px = status_len * 6.5 + 16
    width = int(42 + name_px + status_px + 12)
    status_x = width - int(status_px) - 8

    return f'''<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="32" viewBox="0 0 {width} 32" role="img" aria-label="{name} {status}">
  <rect width="{width}" height="32" rx="16" fill="#0E2421" stroke="#1F4F48" stroke-width="1"/>
  <g transform="translate(10, 7)">
    <rect x="0" y="0" width="18" height="18" rx="4" fill="{icon_accent}" opacity="0.15"/>
    <path d="M4 4c0-1.2 2.2-2 5-2s5 .8 5 2v10c0 1.2-2.2 2-5 2s-5-.8-5-2V4z" fill="#1F4F48"/>
    <ellipse cx="9" cy="4" rx="5" ry="1.8" fill="{icon_accent}"/>
    <path d="M4 7c0 .9 2.2 1.6 5 1.6s5-.7 5-1.6" fill="none" stroke="#9EAE9A" stroke-width="0.8"/>
    <path d="M4 10c0 .9 2.2 1.6 5 1.6s5-.7 5-1.6" fill="none" stroke="#9EAE9A" stroke-width="0.8"/>
  </g>
  <text x="36" y="20" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, Helvetica, Arial, sans-serif" font-size="12" font-weight="600" fill="#F3EAD6">{name}</text>
  <rect x="{status_x}" y="7" width="{int(status_px)}" height="18" rx="9" fill="{status_bg}"/>
  <text x="{status_x + int(status_px)/2}" y="19.5" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, Helvetica, Arial, sans-serif" font-size="9" font-weight="700" fill="{status_text_color}" text-anchor="middle">{status}</text>
</svg>
'''


def make_feature_badge(slug, title, sub, bg, accent):
    t_len = len(title) * 7.5
    s_len = len(sub) * 6.5
    w = int(max(t_len, s_len) + 48)
    return f'''<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="32" viewBox="0 0 {w} 32" role="img" aria-label="{escape(title)}: {escape(sub)}">
  <rect width="{w}" height="32" rx="16" fill="#0E2421" stroke="#1F4F48" stroke-width="1"/>
  <circle cx="16" cy="16" r="6" fill="{accent}"/>
  <text x="32" y="15" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, Helvetica, Arial, sans-serif" font-size="10" font-weight="700" fill="{accent}" letter-spacing="0.5">{escape(title.upper())}</text>
  <text x="32" y="25" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, Helvetica, Arial, sans-serif" font-size="9.5" font-weight="500" fill="#F3EAD6">{escape(sub)}</text>
</svg>
'''


def expected_badges():
    badges = {}
    for slug, name, status, accent, sbg, stxt in ENGINES:
        badges[f"{slug}.svg"] = make_engine_badge(slug, name, status, accent, sbg, stxt)
    for slug, title, sub, bg, accent in FEATURES:
        badges[f"{slug}.svg"] = make_feature_badge(slug, title, sub, bg, accent)
    return badges


def write_badges(output_dir=BADGES_DIR, *, check=False):
    directory = Path(output_dir)
    if not check:
        directory.mkdir(parents=True, exist_ok=True)
    drifted = []
    for filename, svg in expected_badges().items():
        filepath = directory / filename
        current = filepath.read_text(encoding="utf-8") if filepath.exists() else None
        if current != svg:
            drifted.append(filename)
            if not check:
                filepath.write_text(svg, encoding="utf-8")
    return drifted


def main(argv=None):
    parser = argparse.ArgumentParser(description="Generate BookiE brand SVG badges.")
    parser.add_argument("--output-dir", type=Path, default=BADGES_DIR)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args(argv)
    drifted = write_badges(args.output_dir, check=args.check)
    if args.check:
        if drifted:
            print(f"Out-of-date badges in {args.output_dir}: {', '.join(drifted)}")
            return 1
        print(f"Badges up to date in {args.output_dir}")
        return 0
    print(f"Generated badges in {args.output_dir}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
