# Releasing Glyx

Glyx is versioned in **lockstep**: every `@glyx-dev/*` npm package, the
`glyx-cli` npm wrapper, and every Rust crate under `crates/` share one
version. The npm packages call native bindings that ship in the runner, and
the CLI downloads its runner and capability modules by its own version, so
one number tells users what goes together. A package with no changes still
gets the new version, and its changelog says "No changes in this package".

## While you work

Add notes to the `## [Unreleased]` section of each package's `CHANGELOG.md`
you change. That's the only thing to remember between releases.

## To release

```bash
bun run release:version minor --dry-run   # preview: versions, and which changelogs have notes
bun run release:version minor             # patch | minor | major | 1.2.3
```

It needs a clean working tree (commit your work first). It then:

- sets every package and crate to the new version;
- points internal dependencies at it (`^<version>`);
- rolls each changelog's `[Unreleased]` notes into `[<version>] - <date>`;
- refreshes `Cargo.lock`, and prints the commands to finish.

Run it on `dev`, with your work already merged there. Review the diff, then
land the version bump on `main` through pull requests:

```bash
git checkout -b release/v0.2.0
git commit -am "chore: release 0.2.0"
git push -u origin release/v0.2.0
```

1. Open a PR from `release/v0.2.0` into `dev` and merge it once CI is green.
2. Open a PR from `dev` into `main` and merge it.

Use a **merge commit** for the PR into `main`, not squash or rebase: those
create a new commit, and the tag must point at the commit that carries the
bumped versions. Then tag the merged `main` and push the tags:

```bash
git checkout main && git pull
git tag v0.2.0
git tag js-v0.2.0
git push origin v0.2.0 js-v0.2.0
```

Check that `git log -1` shows the merge of the release PR before tagging.

- `v0.2.0` builds and publishes the CLI, runners, signed capability
  modules and signed base V8 snapshots, for Windows, Linux, and macOS (Apple
  silicon and Intel) (`.github/workflows/release.yml`).
- `js-v0.2.0` publishes the npm packages (`.github/workflows/npm-publish.yml`).

Both workflows start by checking that every version equals the tag, so a
mismatched tag stops before anything is built or published.

### A trial run without a tag

Before cutting a release candidate, run the **Release** workflow by hand (Actions, Release, Run workflow). It builds and signs everything
(runners, CLI, base snapshots, ICU data, capability modules, including the AVX2 build of `ai`) on every platform, including Intel macOS, and
**publishes nothing**: the `publish` job only runs for a tag. The artifacts stay on the run's page for 90 days. The versions only have to agree
with each other, and assets are named for the version in the tree. It uses the `release` environment's signing secret, as a tag run does.

## Checks

- `bun run release:check` (also in CI on every push) fails if any package,
  crate or internal dependency drifts from the shared version, or a
  changelog lacks an `[Unreleased]` section.
- `bun run release:check --fix` repairs internal dependency ranges and
  missing `[Unreleased]` headings. It never changes a version.

## Linux glibc baseline

Prebuilt Linux artifacts (the CLI, both runner flavours, the V8 snapshot, the
capability modules and `glyx-media`) target **glibc 2.35 (Ubuntu 22.04) or
older**. The Linux legs of `.github/workflows/release.yml` build inside an
`ubuntu:22.04` container on `ubuntu-latest`, and
`.github/scripts/check_glibc.sh 2.35 …` runs on every Linux binary before it is
uploaded: a reference to a newer `GLIBC_x.y` symbol fails that job instead of
shipping a binary that cannot start on the systems the release claims to
support. CI runs the same container build and check for pull requests.

Do not use the `ubuntu-22.04` runner label: GitHub retires it on 17 April 2027.
`ubuntu-latest` on its own has already jumped from glibc 2.39 (24.04) to 2.43
(26.04); building there silently raised the floor of v0.2.1/v0.2.2. To raise the
minimum, change the container image and `GLIBC_MAX` together, and the documented
minimum in the README at the same time.

The CLI matters as much as the runner: `install.sh` downloads the CLI first,
so a CLI built against a newer glibc fails before any runner is involved.

## One-time setup per new npm package

npm publishing uses Trusted Publishing (OIDC), not a token. Each package's
npm settings must list this repository, `npm-publish.yml` and the `release`
environment as a trusted publisher; see the note at the top of
`npm-publish.yml`. The package also needs a `CHANGELOG.md`.
