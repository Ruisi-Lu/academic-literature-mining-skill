# Install Academic Literature Mining Skill

Install this skill with either its release-pinned prebuilt Rust image or a native Rust build, and
translate its neutral subagent contract into the manifest format supported by the local agent
runtime.

## 1. Acquire the canonical repository

Use this repository as the only canonical installation source:

```text
https://github.com/Ruisi-Lu/academic-literature-mining-skill
```

### Claude Code plugin

Claude Code installs this repository as a plugin. It is the one supported install that is not a
Git checkout. Install it from this repository's own marketplace, or from an organization
marketplace that lists it:

```text
/plugin install academic-literature-mining --marketplace Ruisi-Lu/academic-literature-mining-skill
```

The plugin provides the skill and the `academic-literature-mining:academic-search-worker`
subagent, so skip sections 2 and 3. Claude Code replaces the plugin directory on every update:
never create `projects/`, `.env`, `target/`, or a PDFium cache inside it. Follow "Locate the skill
root and the projects directory" in `SKILL.md`, keep every paper under the user's chosen
`LITMINE_PROJECTS_DIR`, and use the prebuilt image. The rest of this section applies to Git
checkouts.

### Git checkout

Do not assume that the repository is already present, and do not invent a skill-installation
directory. Read the host agent runtime's authoritative documentation or configuration first and
determine:

1. its native skill root or package-installation mechanism;
2. whether it accepts a Git repository URL directly;
3. whether installed skill folder names must match the `name` in `SKILL.md`.

If the runtime accepts Git URLs and preserves a complete non-shallow `.git` directory, install the
canonical URL through that native mechanism. A mechanism that downloads only an archive is not
sufficient. Otherwise, set `INSTALL_DIR` to the absolute native skill path discovered above. Use
`academic-literature-mining` as the folder name unless the runtime requires a different mapping:

```bash
test -n "${INSTALL_DIR:?set INSTALL_DIR to the runtime's native skill path}"
git clone \
  https://github.com/Ruisi-Lu/academic-literature-mining-skill.git \
  "$INSTALL_DIR"
cd "$INSTALL_DIR"
```

The clone must contain complete history and tags so releases can be verified and updates remain
fast-forwardable. Never use `--depth`, download only a source archive, or discard `.git`. If an
existing canonical checkout is shallow, explain that the next command downloads its missing
history, ask before the network operation, and repair it with `git fetch --unshallow --tags origin`.

If `INSTALL_DIR` already exists, do not overwrite or delete it. Confirm that it is a clean Git
checkout of the canonical repository before updating it:

```bash
git -C "$INSTALL_DIR" remote get-url origin
git -C "$INSTALL_DIR" status --short
git -C "$INSTALL_DIR" fetch --tags --prune origin
git -C "$INSTALL_DIR" pull --ff-only
git -C "$INSTALL_DIR" rev-parse --is-shallow-repository
```

Stop if the origin differs, the worktree is dirty, or a fast-forward update is impossible. After
installation, require `rev-parse --is-shallow-repository` to print `false`, record
`git -C "$INSTALL_DIR" rev-parse HEAD`, and verify that `SKILL.md`, `INSTALL.MD`, `Cargo.toml`,
`rust-toolchain.toml`, and `agents/openai.yaml` exist at the repository root.

## 2. Inspect the local agent runtime

Before creating a subagent manifest:

1. Locate and read the runtime's authoritative manifest documentation or existing local examples.
2. Identify its exact fields for agent name, model, prompt, tool permissions, concurrency,
   environment inheritance, working directory, timeout, and structured output.
3. Preserve existing repository agent configuration. Add only the role defined here.
4. Never claim installation succeeded until the runtime accepts or validates the generated
   manifest.

Treat [`assets/subagent-manifest.example.json`](assets/subagent-manifest.example.json) as a
portable contract, not as a runtime-ready file. Translate its semantics into the runtime's native
format.

## 3. Map the search-worker contract

Map these concepts to the local manifest:

| Portable concept | Required native behavior |
| --- | --- |
| `role_id` | Create one role named `academic-search-worker` or the closest valid equivalent. |
| `model_class: budget` | Select the cheapest available model that reliably supports web/API search and strict JSON output. |
| `tools.network_read` | Permit read-only web search and scholarly API requests. |
| `tools.filesystem_write` | Restrict writes to the assigned result file or spool directory. |
| `tools.denied` | Deny shell mutation, Docker, Qdrant writes, secrets, messages, and deployment tools. |
| `max_concurrency` | Start with 4; reduce when scholarly API rate limits require it. |
| `input_contract` | Supply one bounded task conforming to `assets/subagent-task.schema.json`. |
| `output_contract` | Require UTF-8 NDJSON conforming to `assets/subagent-result.schema.json`. |
| `prompt_template` | Install `assets/search-subagent-prompt.md` as the role's system/task prompt. |

Do not pass `GEMINI_API_KEY`, `QDRANT_API_KEY`, `SEMANTIC_SCHOLAR_API_KEY`,
`ELSEVIER_API_KEY`, or unrelated environment variables to search workers. The coordinator alone
imports and verifies results.

## 4. Shard discovery work

Have the coordinator generate bounded tasks by splitting:

- research-query variants;
- year ranges;
- source families such as Crossref, OpenAlex, arXiv, PubMed, and publisher or repository pages;
- citation directions such as references, cited-by works, systematic reviews, and recent work.

Assign a stable `task_id` to each shard. Require DOI, arXiv ID, or OpenAlex ID for every candidate.
The cheap model may discover candidates, but it must not decide final academic value, open-access
authorization, retraction status, or citation completeness.

Concatenate successful worker outputs into one NDJSON file, then import it:

```bash
cargo run --release --manifest-path Cargo.toml -- \
  import-agent-results projects/<slug>/inbox/candidates.ndjson \
  --workspace projects/<slug>
```

The Rust coordinator resolves persistent identifiers against authoritative metadata, deduplicates
records, and applies the quality gates. Invalid or unverifiable worker output is rejected.

## 5. Select and prepare the Rust CLI

Ask whether the user wants the prebuilt Docker image or a native Rust build. Recommend the image
when Docker Compose is already available because it includes the release binary and PDFium. If
Docker is missing, point to <https://docs.docker.com/engine/install/> (or the applicable official
Docker Desktop instructions), explain the host-level changes, and install it only after explicit
authorization. Native mode remains supported.

Read [`references/project-isolation.md`](references/project-isolation.md). Ask the user to choose
or confirm a unique paper slug, refuse to overwrite an existing project, and create its runtime
workspace in either mode:

```bash
PROJECT_SLUG=paper-a
test ! -e "projects/$PROJECT_SLUG"
mkdir -p "projects/$PROJECT_SLUG"
cp .env.example "projects/$PROJECT_SLUG/.env"
cp assets/research-plan.example.json "projects/$PROJECT_SLUG/research-plan.json"
```

Replace `paper-a` before running these commands. Set `LITMINE_PROJECT` in the new `.env` to the
exact same slug. Never copy another paper's workspace to initialize this one.

For a managed install, use the managed-install commands in
[`references/project-isolation.md`](references/project-isolation.md) instead: the workspace lives
under `LITMINE_PROJECTS_DIR`, never under the skill root.

### Prebuilt release image

Never guess an image tag and never substitute `latest`. Read the package version `X.Y.Z` from the
checked-out `Cargo.toml`; the only acceptable image for that checkout is
`ghcr.io/ruisi-lu/academic-literature-mining-skill:X.Y.Z`, backed by the published GitHub Release
`vX.Y.Z`. Fetch tags, verify the exact tag exists in this complete clone, and verify the release is
published and not a draft at:

```text
https://github.com/Ruisi-Lu/academic-literature-mining-skill/releases/tag/vX.Y.Z
```

Set `LITMINE_VERSION=X.Y.Z` in `projects/<slug>/.env`. Confirm that `LITMINE_IMAGE` remains the canonical GHCR
path, explain the image download and disk impact, and then pull and verify the exact image:

```bash
git fetch --tags --prune origin
git rev-parse --verify "refs/tags/vX.Y.Z^{commit}"
docker compose --env-file "projects/$PROJECT_SLUG/.env" pull litmine
docker compose --env-file "projects/$PROJECT_SLUG/.env" run --rm --no-deps \
  litmine --version
docker image inspect \
  "ghcr.io/ruisi-lu/academic-literature-mining-skill:X.Y.Z" \
  --format '{{ index .Config.Labels "org.opencontainers.image.version" }}'
```

Replace `X.Y.Z` before running commands; do not enter placeholders literally. The reported binary
and OCI label must both match. A managed install has no Git history: skip the two `git` commands,
verify the published release at the URL above (for example with
`gh release view vX.Y.Z --repo Ruisi-Lu/academic-literature-mining-skill`), and still require the
binary version and OCI label to match. The release workflow publishes Linux `amd64` and `arm64` images. If
the release, tag, architecture, or public image is unavailable, report the exact failed check and
use the native mode instead of silently pulling another tag. A registry login is appropriate only
for a user who is legitimately authorized to access a private package.

### Native release build

Native mode needs a Git checkout; never build inside a managed install. From the skill directory:

```bash
rustup toolchain install 1.97.1 --profile minimal --component clippy,rustfmt
rustc --version
cargo build --release --locked
```

The project pins Rust `1.97.1` through `rust-toolchain.toml`. If Rust is managed without rustup,
install that compatible toolchain and run Cargo directly.

Read [`references/user-interaction.md`](references/user-interaction.md) and guide the user through
every missing parameter. Do not ask them to paste a key into chat or expose secret values while
checking configuration. In particular:

- get `GEMINI_API_KEY` from <https://aistudio.google.com/apikey>;
- get `OPENALEX_API_KEY` from <https://openalex.org/settings/api> when OpenAlex is selected;
- set `CONTACT_EMAIL` for Crossref requests;
- ask before enabling optional Semantic Scholar enrichment and, if accepted, request its key at
  <https://www.semanticscholar.org/product/api#api-key-form>.
- ask before enabling `use_sciencedirect_abstracts` and, if accepted, have the user sign in,
  review the API terms, and request `ELSEVIER_API_KEY` at <https://dev.elsevier.com/>. Store it only
  in this paper's `.env`; do not ask the user to paste it into chat.

Set real secrets only in the selected project's `.env`. Keep both required model IDs unchanged:

```dotenv
GEMINI_EMBED_MODEL_ID=gemini-embedding-2
GEMINI_DECISION_MODEL_ID=gemini-decision-2
```

## 6. Start Qdrant

The bundled self-hosted Qdrant does not issue a vendor token. Guide the user to generate a
different strong local secret for this paper (for example, `openssl rand -hex 32`) and set it as
`QDRANT_API_KEY` in `projects/<slug>/.env`. Docker Compose and the Rust client read the same value.

In container mode, explain that the next command starts a persistent service only on this paper's
private Compose network and project-scoped volume, then start it after the user is ready:

```bash
docker compose --env-file "projects/$PROJECT_SLUG/.env" up -d qdrant
```

In native Rust mode only, choose a unique loopback port, set matching `QDRANT_HOST_PORT` and
`QDRANT_URL` values in the project `.env`, and explicitly apply the native override:

```bash
docker compose \
  -f docker-compose.yml -f docker-compose.native.yml \
  --env-file "projects/$PROJECT_SLUG/.env" up -d qdrant
```

Do not expose ports 6333 or 6334 beyond loopback without TLS and network access controls.

## 7. Validate the installation

The prebuilt image already contains PDFium. Validate its Gemini configuration, bundled PDFium, and
Qdrant without a host Rust toolchain:

```bash
docker compose --env-file "projects/$PROJECT_SLUG/.env" run --rm litmine \
  doctor --check-qdrant
docker compose --env-file "projects/$PROJECT_SLUG/.env" run --rm litmine \
  init --workspace /workspace
```

For native mode, explain that `--prepare-pdfium` downloads and caches a native PDFium library. Ask
before enabling that switch, then validate Gemini configuration, Qdrant, and the Rust tests:

```bash
cargo run --release --locked -- \
  --env-file "projects/$PROJECT_SLUG/.env" \
  doctor --prepare-pdfium --check-qdrant
cargo test --locked
```

In native mode, `PDFIUM_AUTO_CACHE_DIR` defaults to a skill-local `.cache/pdfium`. In container
mode, the release image supplies a read-only cache under `/opt/litmine/pdfium`. PDFium extracts
each page's embedded native text and renders its complete page image. The pipeline combines both
for model input, performs no local OCR, and falls back to image-only for pages without a usable
text layer.

`doctor` alone validates configuration offline. Add `--check-gemini` to make one minimal live
embedding and one decision; it proves that the key, both pinned models, and `QDRANT_VECTOR_SIZE`
work before a long run depends on them. Explain that it sends two small billable requests and run
it once the user agrees.

## 8. Run a corpus

Before editing the plan, ask whether to enable `include_preprints`, `include_paywalled`,
`use_google_scholar_library_access`, `use_sciencedirect_abstracts`, and optional Semantic Scholar
enrichment. All are disabled by default. Enabling paywalled access requires the lawful-access and
external-processing confirmation in
[`references/user-interaction.md`](references/user-interaction.md).

```bash
cargo run --release --locked -- \
  --env-file "projects/$PROJECT_SLUG/.env" \
  mine --plan "projects/$PROJECT_SLUG/research-plan.json" \
  --workspace "projects/$PROJECT_SLUG" --max-candidates 1000
```

For the prebuilt image, mount only the selected paper's ignored project workspace at `/workspace`:

```bash
docker compose --env-file "projects/$PROJECT_SLUG/.env" run --rm litmine \
  mine --plan /workspace/research-plan.json \
  --workspace /workspace --max-candidates 1000
```

For controlled or resumable execution, run `discover`, `screen`, `download`, `render`, `ingest`,
and `export` separately. Inspect `target/release/litmine --help` for exact options.

When paywalled searching is enabled, `download` returns official publisher/DOI links and one exact
destination path per pending PDF. If the separately approved Google Scholar option is enabled,
follow [`references/chrome-library-access.md`](references/chrome-library-access.md); otherwise
present the links and paths to the user and pause. After the file is placed, rerun `download` to
validate, hash, and register it, then continue with `render`, `ingest`, `audit`, and `export`.
Never automate restricted access or receive publisher credentials. Container handoffs report a
path below `/workspace`; its host equivalent is the same relative path below
`INSTALL_DIR/projects/<slug>/` (or `LITMINE_PROJECTS_DIR/<slug>/` for a managed install), which is
bind-mounted read-write. SQLite lives at
`projects/<slug>/state.sqlite3`; it is embedded workspace state and does not need a Compose
service.

Chrome DevTools MCP is a user-scope optional dependency, not a repository dependency. Do not add
Node/npm, `.prototools`, Chrome settings, or an MCP manifest here. If `chrome-devtools` is absent,
explain the official setup and security implications, request explicit authorization, and only
then install it through the host runtime with proto-managed Node/npm. Reload the runtime and verify
the tools before use; without authorization, retain the manual fallback.

When upgrading a workspace created with version `0.1.0`, run
`refresh-metadata --workspace projects/<slug>` followed by
`screen --plan <preserved-plan> --workspace projects/<slug>`. This re-resolves
DOI-backed arXiv preprints through Crossref and queues verified formal versions
for screening without discarding the authorized arXiv PDF or provenance.
`screen` also performs the metadata refresh automatically.

For existing records rejected only because their public metadata omitted the abstract, do not
repeat discovery. Ask whether to enable ScienceDirect enrichment; if accepted, place the user's
own `ELSEVIER_API_KEY` in this paper's `.env`, set `use_sciencedirect_abstracts` to `true`, and
rerun `screen`. It requests only DOI-matched `META_ABS` metadata. If the user declines or the API
cannot return an abstract, the record remains eligible for conservative bibliographic triage and
the authorized PDF handoff.

When upgrading a corpus produced by the older image-only pipeline, run
`render --refresh-existing` followed by `ingest` once. The SQLite migration is automatic, while
the explicit refresh avoids unexpectedly rerendering every indexed PDF during normal runs.

For any workspace created before per-paper isolation, follow
[`references/project-isolation.md`](references/project-isolation.md). After placing it under one
authorized `projects/<slug>/`, run `init` once to persist `corpus_id`, then re-ingest its queued
pages into `academic_literature_v3` before querying.

When upgrading a corpus that was indexed with the retired NVIDIA Nemotron models, replace the
`NVIDIA_*` and `NEMOTRON_*` lines in `projects/<slug>/.env` with the Gemini settings from the new
`.env.example`, set `QDRANT_COLLECTION=academic_literature_v3` and `QDRANT_VECTOR_SIZE=3072`, and
run `ingest` once. `ingest` detects that the embedding model changed and embeds every page again;
`query` refuses to search until it has. Rendered pages are reused, and the old collection stays in
that paper's Qdrant volume until the user authorizes its removal.

For every later upgrade, require a clean worktree, fetch complete history and tags, and use
`git pull --ff-only`. Then reread the new `Cargo.toml` version, verify its matching published
`vX.Y.Z` release, update `LITMINE_VERSION` in `projects/<slug>/.env`, and pull that exact image.
Never update the container independently of its complete Git checkout.

For a managed install, update through the runtime's plugin manager instead (in Claude Code,
`claude plugin update` or the organization's plugin sync), start a new session, and then apply the
same version steps. Workspaces under `LITMINE_PROJECTS_DIR` are not touched by the update.
