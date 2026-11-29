# Contributing to BookiE

BookiE is a Linux-first native database client. GPUI is the primary frontend for new work and the 0.3.0 path on `main` ([ADR 0058](docs/decisions/0058-gpui-primary-gtk-historical.md)). Live docs target GPUI; do not re-add GTK filler ([ADR 0060](docs/decisions/0060-erase-gtk-from-live-docs.md)). Current development happens on the `main` branch. Pull requests target `main` in [`cozyGarage/BookiE`](https://github.com/cozyGarage/BookiE).

## Start here

- Read [`AGENTS.md`](AGENTS.md) for contributor rules, worktrees, tests, security, commits and review workflow.
- Visual language and tokens: [`DESIGN.md`](DESIGN.md) (sole visual authority). Building rules, surface placement and the review checklist: [docs/ui-design.md](docs/ui-design.md).
- Read the [documentation map](docs/README.md) and choose work from [Project #3](https://github.com/users/cozyGarage/projects/3). Each issue lists its acceptance criteria.
- The Cargo workspace is at the repository root. [Architecture](ARCHITECTURE.md) explains crate boundaries and data flow.

## Development setup

Install Rust 1.98 and follow the [README](README.md) and [platform guide](docs/platforms.md). Replace `OWNER` with your GitHub account, then clone your fork and check the environment:

```bash
git clone https://github.com/OWNER/BookiE.git
cd BookiE
git checkout main
rustc --version
scripts/gpui-cargo.sh check --locked
```

Building or packaging the published Latest (`bookie-app`) line needs the toolkit floor and host notes in the [GTK packaging archive](docs/archive/gtk/platforms-packaging.md).

## Validation

Use the [validation playbook](docs/validation-playbook.md) to select local checks for your change and identify the applicable required checks. Do not treat a skipped check as a pass.

## Contributor credits

The avatar list in [`CONTRIBUTORS.md`](CONTRIBUTORS.md) and the README Contributors section is generated. Refresh both from the repository root after merges that add new GitHub contributors:

```bash
python3 scripts/generate-contributors.py
```

Use `python3 scripts/generate-contributors.py --check` to verify the files match the API without writing. The script prefers the `gh` CLI; without it, set `GITHUB_TOKEN` or `GH_TOKEN` for authenticated GitHub API access.

## Reporting bugs

Open a [bug report](https://github.com/cozyGarage/BookiE/issues/new?template=bug_report.yml) with the BookiE version, Linux distribution, desktop session, reproduction steps, database type and version, and redacted logs. Never attach credentials, tokens, connection strings, SQL parameters or unmasked database values.

Contributions are licensed under [AGPL-3.0-or-later](LICENSE).
