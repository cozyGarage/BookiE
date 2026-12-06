#!/usr/bin/env python3
"""Generate the third-party license notice bundle for the GPUI Linux archive."""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tomllib


ROOT = Path(__file__).resolve().parents[1]
GPUI_MANIFESTS = [
    (ROOT / "apps/gpui/Cargo.toml", []),
    (ROOT / "crates/agentd/Cargo.toml", ["kerberos"]),
    (ROOT / "crates/ssh/Cargo.toml", []),
    (ROOT / "crates/audit/Cargo.toml", []),
]
CONFIG = ROOT / "about.toml"


def generate() -> str:
    accepted = tomllib.loads(CONFIG.read_text())["accepted"]
    deny_allow = tomllib.loads((ROOT / "deny.toml").read_text())["licenses"]["allow"]
    if set(accepted) != set(deny_allow):
        raise RuntimeError("about.toml accepted licenses differ from deny.toml [licenses].allow")
    licenses_by_text: dict[tuple[str, str], set[str]] = {}
    for manifest, features in GPUI_MANIFESTS:
        command = [
            os.environ.get("CARGO_ABOUT", "cargo-about"),
            "generate",
            "--manifest-path",
            str(manifest),
            "--format",
            "json",
            "--config",
            str(CONFIG),
            "--locked",
            "--fail",
        ]
        if features:
            command.extend(["--features", ",".join(features)])
        result = subprocess.run(command, cwd=ROOT, check=False, capture_output=True, text=True)
        if result.returncode:
            raise RuntimeError(result.stderr.strip() or f"cargo-about failed for {manifest.relative_to(ROOT)}")
        inventory = json.loads(result.stdout)
        licenses = inventory.get("licenses")
        if not isinstance(licenses, list) or not licenses:
            raise RuntimeError(f"cargo-about returned no license inventory for {manifest.relative_to(ROOT)}")
        for license_item in licenses:
            license_id = license_item.get("id")
            text = license_item.get("text")
            if not isinstance(license_id, str) or not isinstance(text, str) or not text.strip():
                raise RuntimeError(f"cargo-about returned incomplete license data: {license_item!r}")
            users = license_item.get("used_by", [])
            normalized_text = text.replace("\r\n", "\n").replace("\r", "\n").strip()
            key = (license_id, normalized_text)
            packages = licenses_by_text.setdefault(key, set())
            for entry in users:
                package = entry.get("crate", {}) if isinstance(entry, dict) else {}
                name, version = package.get("name"), package.get("version")
                if isinstance(name, str) and isinstance(version, str):
                    packages.add(f"{name} {version}")
    if not licenses_by_text:
        raise RuntimeError("cargo-about returned no license inventory")

    graphs = "GPUI, agent daemon, askpass and audit"
    sections: list[str] = [
        "# Third-party software notices",
        "",
        f"BookiE includes the third-party Rust packages listed below. License texts are generated from the locked {graphs} dependency graphs with cargo-about.",
        "",
        "This file records the license expressions declared by package authors and the corresponding license text resolved by cargo-about. Review upstream package metadata when redistributing modified builds.",
    ]
    for (license_id, text), package_set in sorted(licenses_by_text.items()):
        packages = sorted(package_set)
        if not packages:
            raise RuntimeError(f"license {license_id} has no attributed packages")
        sections.extend(["", f"## {license_id}", "", "Packages:", ""])
        sections.extend(f"- `{package}`" for package in packages)
        sections.extend(["", "```text", text.strip(), "```"])
    return "\n".join(sections) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--gpui-output", type=Path, required=True, help="write notices for the Linux GPUI archive and its helpers"
    )
    args = parser.parse_args()
    try:
        generated = generate()
    except (OSError, RuntimeError, json.JSONDecodeError) as error:
        print(f"third-party notice generation failed: {error}", file=sys.stderr)
        return 1
    args.gpui_output.write_text(generated)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
