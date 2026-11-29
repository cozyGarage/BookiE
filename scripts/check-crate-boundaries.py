#!/usr/bin/env python3
"""Fail when a workspace crate depends on a layer it may not use.

The allowed direction is the one in AGENTS.md "Workspace architecture" and ADR 0018: dependencies point
toward `core`, shared crates may not depend on a GUI toolkit or native gettext, and nothing depends on the application.
Normal and build dependencies are checked against an allowlist, and so is every crate they pull in
transitively. Development dependencies may add test-only edges to other workspace crates, but never to the
application or to a GUI crate.
"""

from __future__ import annotations

import json
import re
import subprocess
import sys
import tomllib
from pathlib import Path

APP = "bookie-app"
GUI = {
    "gtk4", "gtk4-sys", "gdk4", "gdk4-sys", "gdk-pixbuf", "gio", "gio-sys", "glib", "glib-sys",
    "pango", "cairo-rs", "libadwaita", "libadwaita-sys", "sourceview5", "relm4", "relm4-macros",
}
GTK_GETTEXT = {"gettext-rs", "gettext-sys"}
DRIVERS = {
    f"bookie-driver-{engine}"
    for engine in ("cassandra", "clickhouse", "duckdb", "mongodb", "mssql", "mysql", "oracle", "postgres", "redis", "sqlite")
}
TEST_CRATES = {"bookie-data-integrity-tests", "bookie-driver-tls-tests", "bookie-release-tests"}
ALLOWED = {
    "bookie-core": set(),
    "bookie-ssh": set(),
    "bookie-checks": set(),
    "bookie-kafka-browser": set(),
    "bookie-avro-container": set(),
    "bookie-pg-sessions": {"bookie-core"},
    "bookie-dump": {"bookie-core"},
    "bookie-policy": {"bookie-core"},
    "bookie-storage": {"bookie-core", "bookie-policy"},
    "bookie-transport": {"bookie-core", "bookie-policy", "bookie-ssh", "bookie-storage"},
    "bookie-results": {"bookie-core"},
    "bookie-app-services": {
        "bookie-core", "bookie-checks", "bookie-kafka-browser", "bookie-mcp", "bookie-pg-sessions", "bookie-dump", "bookie-policy", "bookie-results", "bookie-ssh", "bookie-storage",
        "bookie-transport",
    },
    "bookie-mcp": {"bookie-core", "bookie-policy", "bookie-storage"},
    "bookie-agentd": {
        "bookie-core", "bookie-policy", "bookie-ssh", "bookie-storage", "bookie-transport",
        "bookie-mcp", "bookie-driver-registry", *DRIVERS,
    },
    "bookie-audit": {"bookie-app-services"},
    "bookie-driver-registry": {"bookie-core", *DRIVERS},
    **{driver: {"bookie-core"} for driver in DRIVERS},
}


def kinds(dependency):
    return {entry["kind"] for entry in dependency["dep_kinds"]}


def check(metadata):
    names = {package["id"]: package["name"] for package in metadata["packages"]}
    workspace = {names[member] for member in metadata["workspace_members"]}
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    ids = {name: package_id for package_id, name in names.items()}
    problems = []
    for name in sorted(workspace):
        if name != APP and name not in ALLOWED and name not in TEST_CRATES:
            problems.append(f"{name} is not classified; add it to ALLOWED or TEST_CRATES in scripts/check-crate-boundaries.py")
            continue
        node = nodes[ids[name]]
        direct = [dep for dep in node["deps"] if names[dep["pkg"]] in workspace]
        for dep in direct:
            target = names[dep["pkg"]]
            if target == APP:
                problems.append(f"{name} depends on {APP}; nothing may depend on the application")
            elif kinds(dep) & {None, "build"} and name in ALLOWED and target not in ALLOWED[name]:
                problems.append(f"{name} may not depend on {target}")
        if name != APP:
            dependencies = closure(ids[name], nodes, names)
            gui_dependencies = dependencies & GUI | {
                dependency for dependency in dependencies if dependency == "gpui" or dependency.startswith("gpui-")
            }
            for gui in sorted(gui_dependencies):
                problems.append(f"{name} reaches the GUI crate {gui} through its dependencies")
            for gettext in sorted(dependencies & GTK_GETTEXT):
                problems.append(f"{name} reaches native gettext package {gettext}; GTK owns gettext")
    return problems


EXPERIMENT_ALLOWED = {"bookie-core", "bookie-results", "bookie-app-services", "bookie-driver-registry"}


def experiment_problems(experiments, gpui_app=None):
    problems = []
    manifests = sorted(Path(experiments).glob("*/Cargo.toml"))
    if gpui_app:
        manifests.append(Path(gpui_app) / "Cargo.toml")
    for manifest in manifests:
        data = tomllib.loads(manifest.read_text())
        for section in (data, *data.get("target", {}).values()):
            for table in ("dependencies", "dev-dependencies", "build-dependencies"):
                for name, spec in section.get(table, {}).items():
                    package = spec.get("package", name) if isinstance(spec, dict) else name
                    if package.startswith("bookie-") and package not in EXPERIMENT_ALLOWED:
                        problems.append(f"{manifest.parent.name} may not depend on {package} (ADR 0041)")
    return problems


def gpui_lock_problems(lockfile):
    packages = {package["name"] for package in tomllib.loads(lockfile.read_text())["package"]}
    return [
        f"GPUI lockfile includes GTK-owned package {package}"
        for package in sorted(packages & (GUI | GTK_GETTEXT))
    ]


def gpui_patch_problems(root):
    gpui = root / "apps" / "gpui"
    root_manifest = tomllib.loads((root / "Cargo.toml").read_text())
    gpui_manifest = tomllib.loads((gpui / "Cargo.toml").read_text())
    packages = {package["name"] for package in tomllib.loads((gpui / "Cargo.lock").read_text()).get("package", [])}
    root_patches = root_manifest.get("patch", {}).get("crates-io", {})
    gpui_patches = gpui_manifest.get("patch", {}).get("crates-io", {})
    problems = []
    for name, patch in root_patches.items():
        if name not in packages or not isinstance(patch, dict) or "path" not in patch:
            continue
        gpui_patch = gpui_patches.get(name, {})
        if not isinstance(gpui_patch, dict) or "path" not in gpui_patch or (
            (root / patch["path"]).resolve() != (gpui / gpui_patch["path"]).resolve()
        ):
            problems.append(f"GPUI must use the root workspace vendor patch for {name}")
    return problems


def default_member_problems(metadata):
    names = {package["id"]: package["name"] for package in metadata["packages"]}
    return ["GTK must not be a default workspace member"] if any(
        names[member] == APP for member in metadata["workspace_default_members"]
    ) else []


def unlisted_in_preflight(metadata, preflight):
    names = {package["id"]: package["name"] for package in metadata["packages"]}
    workspace = {names[member] for member in metadata["workspace_members"]}
    block = re.search(r"CRATES=\((.*?)\)", preflight, re.S)
    listed = set(block.group(1).split()) if block else set()
    exempt = {APP, "bookie-driver-duckdb"}
    return [
        f"{name} is missing from CRATES in scripts/preflight.sh" for name in sorted(workspace - listed - exempt)
    ]


def closure(start, nodes, names):
    seen, stack = {start}, [start]
    while stack:
        current = stack.pop()
        included = {None, "build", "dev"} if current == start else {None, "build"}
        for dep in nodes[current]["deps"]:
            if kinds(dep) & included and dep["pkg"] not in seen:
                seen.add(dep["pkg"])
                stack.append(dep["pkg"])
    return {names[package_id] for package_id in seen if package_id != start}


def main():
    output = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked"], capture_output=True, text=True, check=False
    )
    if output.returncode != 0:
        print(output.stderr, file=sys.stderr)
        return output.returncode
    metadata = json.loads(output.stdout)
    preflight = (Path(__file__).resolve().parent / "preflight.sh").read_text()
    root = Path(__file__).resolve().parents[1]
    experiments = root / "experiments"
    gpui_app = root / "apps" / "gpui"
    problems = (
        check(metadata)
        + unlisted_in_preflight(metadata, preflight)
        + default_member_problems(metadata)
        + experiment_problems(experiments, gpui_app)
        + gpui_lock_problems(gpui_app / "Cargo.lock")
        + gpui_patch_problems(root)
    )
    for problem in problems:
        print(f"error: {problem}", file=sys.stderr)
    if problems:
        print(f"crate boundaries: {len(problems)} error(s)", file=sys.stderr)
        return 1
    print("crate boundaries: ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
