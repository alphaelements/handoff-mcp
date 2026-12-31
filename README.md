# handoff-mcp

An MCP server that gives AI coding agents persistent memory across sessions.

When you close a Claude Code session and start a new one, the new session has no idea what the previous one was doing. handoff-mcp solves this by saving session context — tasks, decisions, blockers, and file pointers — to a local `.handoff/` directory that the next session can load automatically.

**New here? Read the [guide in the wiki](https://github.com/alphaelements/handoff-mcp/wiki).** It explains how to manage development with an AI agent, from the idea to the release: [Getting Started](https://github.com/alphaelements/handoff-mcp/wiki/Getting-Started), [Development Flow](https://github.com/alphaelements/handoff-mcp/wiki/Development-Flow), and the reference of all [tools](https://github.com/alphaelements/handoff-mcp/wiki/Reference-Tools), [commands](https://github.com/alphaelements/handoff-mcp/wiki/Reference-CLI) and [settings](https://github.com/alphaelements/handoff-mcp/wiki/Reference-Configuration).

## The Problem

AI coding sessions are stateless. Every new session starts from zero:

- **"What was I working on?"** — the agent doesn't know
- **"What decisions were made?"** — lost with the previous context window
- **"What's left to do?"** — you have to re-explain everything

This gets painful fast on multi-session projects.

## How It Works

```
Session 1                          Session 2
┌──────────────┐                   ┌──────────────┐
│ Working...   │   .handoff/       │ load_context │
│              │──────────────────>│  ↓ guidance  │
│ save_context │   tasks/          │ save_context │
│  - close     │   sessions/      │  (active)    │
│  - summary   │   config.toml    │  ↓ work...   │
│  - decisions │                   │ save_context │
│  - blockers  │                   │  (close)     │
└──────────────┘                   └──────────────┘
```

At session start, the agent calls `handoff_load_context` to pick up where things left off. If no active session exists, the response includes `session_guidance` prompting the agent to establish one via `handoff_save_context` with `session_status: "active"` — this creates a persistent `.active.json` that survives interruptions. At session end, the agent calls `handoff_save_context` (defaulting to `session_status: "closed"`) to close the session.

## Installation

### Codex CLI plugin (recommended for Codex users)

Install the Handoff binary, add the GitHub marketplace, install the Codex Task
Loop plugin, and register the Handoff MCP server:

```bash
npm install -g handoff-mcp-server
codex plugin marketplace add alphaelements/handoff-mcp
codex plugin add handoff-task-loop-codex@handoff-mcp-marketplace
codex mcp add handoff -- handoff-mcp
```

Confirm the plugin and MCP server, then begin a new Codex session:

```bash
handoff-mcp --version
codex plugin list
codex mcp get handoff
```

Use `$handoff-session-loop` only when you want to explicitly run ready Handoff
tasks through the Codex developer, tester, and reviewer loop. For regular
session continuity, use the Handoff MCP tools and this repository's
[`AGENTS.md`](AGENTS.md) guidance.

**Local checkout:** replace `alphaelements/handoff-mcp` with the absolute path
to this repository in the marketplace command. Reinstall the plugin after an
update and start a new Codex session so it reloads the bundled skill.

**Direct MCP alternative:** users who do not need the task loop can install the
binary and run only `codex mcp add handoff -- handoff-mcp`. This supplies the
Handoff tools but not `$handoff-session-loop`.

For a controlled non-interactive loop, permit Handoff MCP writes for that one
invocation; otherwise `codex exec` can cancel task-state changes:

```bash
codex exec -c 'mcp_servers.handoff.default_tools_approval_mode = "auto"' \
  --sandbox workspace-write '$handoff-session-loop <scoped task request>'
```

**Updating:** run `codex plugin marketplace upgrade handoff-mcp-marketplace`,
then reinstall with `codex plugin add handoff-task-loop-codex@handoff-mcp-marketplace`.
Update the binary separately with `npm install -g handoff-mcp-server@latest`
or `cargo install handoff-mcp --force`.

> **Claude Code compatibility:** Codex uses `$handoff-session-loop`; Claude
> Code uses `/session-loop` and `/research-loop`. The Codex plugin does not
> execute Claude commands, agents, or Workflow DSL.

### Claude Code Plugin (recommended)

The easiest way to install handoff-mcp is as a Claude Code plugin.

```bash
# 1. Install the binary (required — the plugin calls it)
npm install -g handoff-mcp-server
# or: cargo install handoff-mcp

# 2. Add the marketplace (GitHub repo)
/plugin marketplace add alphaelements/handoff-mcp

# 3. Install the plugin (MCP server + skills)
/plugin install handoff-mcp@handoff-mcp-marketplace

# 4. Apply the change
/reload-plugins
```

This registers the MCP server and all skills automatically — no manual
`.mcp.json` or skill file setup needed. The `handoff-mcp` plugin is enabled
on install, so no separate `/plugin enable` is needed. Run `/reload-plugins`
to pick up the change mid-session (a Claude Code restart also applies it).

> **Naming**: `handoff-mcp` is the *plugin* name; `handoff-mcp-marketplace`
> is the *marketplace* name (the `name` field in `.claude-plugin/marketplace.json`).
> Install commands always use `<plugin>@<marketplace>`.

#### Platform support

The npm package ships **prebuilt binaries** — no Rust toolchain, no compiler,
and no install scripts are needed. npm downloads only the binary matching your
platform.

| Platform | x64 | arm64 |
|---|---|---|
| Linux (glibc 2.35+) | ✅ | ✅ |
| macOS | ✅ | ✅ |
| Windows | ✅ | ✅ |

WSL works as a plain Linux install. For anything else — musl/Alpine, FreeBSD,
32-bit, or glibc older than 2.35 — install with `cargo install handoff-mcp`
instead, which builds from source.

If you already have a binary you built yourself, point the npm wrapper at it
with `HANDOFF_MCP_BINARY_PATH=/path/to/handoff-mcp`.

> **Note**: installing with `--omit=optional` skips the prebuilt binary and
> leaves the CLI unable to start. Reinstall without that flag.
>
> **Alpine / musl**: the Linux binaries are glibc-linked. npm may install one
> anyway, and it fails to exec with a confusing "not found" error even though
> the file is present. Use `cargo install handoff-mcp` on musl systems.

**Optional: task loop (automated TDD + research workflows)**

```bash
/plugin install handoff-task-loop@handoff-mcp-marketplace
/plugin enable handoff-task-loop@handoff-mcp-marketplace
/reload-plugins
```

Adds `/session-loop` (parallel TDD implementation, adversarial testing, Opus
review), `/research-loop` (multi-agent investigation, verification, spec
drafting) and `/bugfix-loop` (one bug: failing test first, approval, fix, the
same test, the full suite). See [plugin-task-loop/README.md](plugin-task-loop/README.md).

`/session-loop plan: <selector>` (and `/session-loop` without arguments when the
project has an active plan) works through a [plan](#continuing-a-plan) instead of
all `todo` tasks: it shows the next tasks, asks for approval as the plan says,
and goes on until something needs you.

A plan can run found bugs beside its own work, and its `track_mode` says how:
`alternate` takes turns between the two, `agents` does both in one session when
their files are apart, and `worktree` gives each developer a git worktree of its
own that Claude Code makes (`isolation: worktree`); the session shows who works
on what and the target branch before it starts. Their branches are merged with
[`handoff_worktree_merge`](#merging-worktree-branches) only, then tested and
reviewed together. A task whose branch is not merged waits in `review` with the
label `awaiting-merge` and is `done` only after the merge and a passing test
suite. A merge into a default branch always asks you first. Codex runs the
tracks one after the other.

`/session-loop` and `/bugfix-loop` do not stop to ask about a design decision the
spec leaves open: they take the option they recommend and file it on the User
Review Board for you to confirm or change later. Each session plan says which of
the two is in use, what set it, how to change it and how many of those decisions
are still open. Pushing, publishing,
irreversible deletion or data migration, costs, contracts, rewriting a baseline
you approved, merging into the default branch and the `stop` conditions of a plan
always wait for your answer. To be asked before each decision instead, as before,
set `[session_loop] decision_mode = "ask"` in `.handoff/config.toml`, or pass
`decision_mode: ask` for one run.

**Optional: memory auto-injection hooks**

```bash
/plugin install handoff-mcp-hooks@handoff-mcp-marketplace
/plugin enable handoff-mcp-hooks@handoff-mcp-marketplace
/reload-plugins
```

This adds hooks that inject relevant project memories on every prompt and file
edit. Disable anytime with `/plugin disable handoff-mcp-hooks@handoff-mcp-marketplace` —
the MCP server and skills remain active.

> **Important:** The hooks require a `handoff` MCP server entry in the
> project's `.mcp.json`. Run `handoff-mcp setup --mcp-json` in the project
> directory to add it automatically, or add it manually:
>
> ```json
> {
>   "mcpServers": {
>     "handoff": {
>       "type": "stdio",
>       "command": "handoff-mcp",
>       "args": [],
>       "env": {}
>     }
>   }
> }
> ```
>
> Without this entry, the hooks will show "not connected" errors on every
> prompt. The plugin's built-in MCP server is accessible to tools but not
> to hooks — this is a Claude Code limitation.

> The `handoff-task-loop` and `handoff-mcp-hooks` plugins ship with
> `defaultEnabled: false`, so they need an explicit `/plugin enable` step after
> install. The main `handoff-mcp` plugin is `defaultEnabled: true` and skips it.

**Installing the local development version instead**

If you are hacking on handoff-mcp and want Claude Code to load your local
checkout rather than the published GitHub version, register the repository root
(the directory containing `.claude-plugin/marketplace.json`) as a local
marketplace:

```bash
# 1. Build the binary and sync skills + plugin caches
./scripts/install-local.sh

# 2. Register the repo root as a local marketplace (first time only).
#    Use the local path here — not the alphaelements/handoff-mcp shorthand.
/plugin marketplace add /absolute/path/to/handoff-mcp

# 3. Install and apply
/plugin install handoff-mcp@handoff-mcp-marketplace
/reload-plugins
```

After the first setup, re-run `./scripts/install-local.sh` whenever you change
the code, then restart Claude Code (or `/reload-plugins`) to load the rebuilt
version. Note that `install-local.sh` **only rebuilds the binary and refreshes
the plugin cache** — it does not register the marketplace or enable the plugin,
so steps 2 and 3 are a one-time bootstrap.

### Updating

If you installed handoff-mcp as a plugin, it updates along **two independent
paths**, and you need both. The plugin does not bundle the binary:
`plugin.json` registers the MCP server as `command: "handoff-mcp"`, which
Claude Code resolves on your `PATH`. So the marketplace ships the skills and
the plugin manifest, while npm or cargo ships the executable that actually
implements the MCP tools.

(Installed without the plugin, via `cargo install` or `npm install -g` alone?
Then only step 1 and the restart apply.)

Updating only the plugin leaves you on the old MCP tools. Updating only the
binary leaves you on the old skills.

```bash
# 1. Binary — this is what implements the MCP tools
npm install -g handoff-mcp-server@latest
# or: cargo install handoff-mcp --force

# 2. Marketplace catalog — fetch the new version list
/plugin marketplace update handoff-mcp-marketplace

# 3. Plugin — skills and manifest
/plugin update handoff-mcp@handoff-mcp-marketplace

# 4. Restart Claude Code
```

Update the optional plugins the same way if you installed them:

```bash
/plugin update handoff-task-loop@handoff-mcp-marketplace
/plugin update handoff-mcp-hooks@handoff-mcp-marketplace
```

Steps 1 and 3 update different things, and neither substitutes for the other.
`/plugin update` never touches the binary — it swaps the cached plugin directory,
which contains no executable at all — so no amount of restarting will give you
new MCP tools if you skipped step 1. Conversely, step 1 rewrites the file on disk
but the MCP server Claude Code already spawned keeps running the old image, so
you get the new tools only after step 4.

Step 4 is therefore not optional, and `/reload-plugins` is not a substitute: it
refreshes skills, not the MCP server process.

Do not expect step 1 to take effect on its own. An installer that overwrites a
*running* binary in place fails on Linux with `Text file busy`; installers that
replace the file instead (unlink, then create — what `install-local.sh` does)
succeed, and leave the already-running server executing the now-deleted old
image until it restarts. Either way, the new tools appear only after step 4.

Verify the update landed:

```bash
which handoff-mcp          # the binary Claude Code will actually run
handoff-mcp --version
claude plugin list         # plugin version, per marketplace
```

`claude plugin list` reports the version you actually have installed. Note that
`claude plugin details` reads the marketplace source instead, so it shows the
version on offer whether or not you have updated to it — don't use it to
confirm an update.

**Local development checkout**: `./scripts/install-local.sh` does both halves at
once (rebuilds the binary into `~/.local/bin` and refreshes the plugin cache).
Restart Claude Code afterwards.

**Troubleshooting**

- **Plugin or skills don't show up** — run `/reload-plugins`, or restart Claude
  Code. As a last resort, `rm -rf ~/.claude/plugins/cache` and reinstall.
- **`plugin not found`** — refresh the catalog with
  `/plugin marketplace update handoff-mcp-marketplace`, then reinstall.
- **MCP server won't start** — open `/plugin` → **Errors** tab, and confirm the
  binary is on your `PATH` (`which handoff-mcp`).
- **You updated, but the MCP tools still behave like the old version** — you
  almost certainly updated the plugin without updating the binary, or you
  updated the binary but did not restart Claude Code. Work through the four
  steps above in order.
- **An older `handoff-mcp` earlier on your `PATH` shadows the new one.** This is
  the most common cause of "I updated and nothing changed", because
  `npm install -g` and `cargo install` write to *different* directories. List
  every copy and see which one wins:

  ```bash
  type -a handoff-mcp                       # every match, in resolution order
  for d in ${PATH//:/ }; do
    [ -x "$d/handoff-mcp" ] && echo "$d -> $("$d/handoff-mcp" --version)"
  done
  ```

  The first line is the one Claude Code runs. Remove the stale copies (e.g.
  `cargo uninstall handoff-mcp`, or delete the old file), or put the directory
  holding the current binary earlier on your `PATH`.

- **`--version` says the right number but the behavior is old.** A version
  string only changes when a release bumps it, so two builds of the *same*
  version — a stale `cargo install` and a fresh one — report identically.
  Compare the file itself rather than the version:

  ```bash
  ls -l "$(which handoff-mcp)"   # check the mtime
  ```

  When in doubt, reinstall the binary and restart Claude Code.

- **Old versions pile up in the plugin cache.** Claude Code keeps each installed
  version in its own directory under
  `~/.claude/plugins/cache/handoff-mcp-marketplace/<plugin>/<version>/`. This is
  harmless — the active version is recorded in
  `~/.claude/plugins/installed_plugins.json` — but you can reclaim the space by
  deleting the directories for versions you no longer use.

### cargo

```bash
cargo install handoff-mcp
```

### npm

```bash
npm install -g handoff-mcp-server
```

Both install the same binary, by different routes. `cargo install` fetches the
crate from [crates.io](https://crates.io/crates/handoff-mcp) and compiles it,
so it needs a Rust toolchain and works on any target Rust supports.
`npm install` downloads a prebuilt binary for your platform and compiles
nothing — see [Platform support](#platform-support) for the list.

### Build from source

```bash
git clone https://github.com/alphaelements/handoff-mcp.git
cd handoff-mcp
cargo build --release
```

## Setup (non-plugin)

If you installed via cargo/npm (without the plugin), register handoff-mcp as an
MCP server in Claude Code manually:

**Option A** — CLI (recommended):

```bash
claude mcp add -s user handoff -- handoff-mcp
```

The `-s user` flag registers it globally (available in all projects). Verify with `claude mcp get handoff`.

**Option B** — Manual edit of `~/.claude.json`:

```json
{
  "mcpServers": {
    "handoff": {
      "type": "stdio",
      "command": "handoff-mcp",
      "args": []
    }
  }
}
```

### Enable automatic memory injection (optional)

If you installed via the plugin, use `handoff-mcp-hooks` instead (see above).

For non-plugin installs, run:

```bash
handoff-mcp setup
```

This installs Claude Code hooks into `~/.claude/settings.json` and adds a
`handoff` server entry to the project's `.mcp.json` (required for hooks to
connect). It also prepares the project's `CLAUDE.md` and records the project's
commands (see [Project sections and commands](#project-sections-and-commands)).
The command is interactive by default — use `-y` to skip prompts:

```bash
handoff-mcp setup -y                    # non-interactive (auto-approve everything)
handoff-mcp setup --mcp-json            # only add .mcp.json entry (skip hooks)
handoff-mcp setup --claude-md-scaffold  # only add the CLAUDE.md project sections and [commands]
handoff-mcp setup --check               # check hooks, .mcp.json, CLAUDE.md and [commands] (see Readiness check)
```

Restart Claude Code after running setup. An argument `setup` does not know is
rejected (`handoff-mcp setup --help` lists them).

### Project sections and commands

`handoff-mcp setup` runs in the project directory and, besides the
`Session Handoff` section, adds the sections the task-loop agents read from
`CLAUDE.md`: **Build & Test**, **Coding Rules**, **Project Structure** and
**Documentation Contract**.

- A section counts as present when `CLAUDE.md` has a heading with that title
  (any heading level, case-insensitive; headings inside fenced code blocks do
  not count). A section that is present is never
  changed; only missing ones are appended, after the existing content. Running
  setup again changes nothing.
- Without a `CLAUDE.md`, setup creates one.
- Every field setup cannot fill in is marked `TODO(handoff)`. Replace each marker
  with the real value, or with `n/a` when the project has no such step.

The commands themselves live in the `[commands]` section of
`.handoff/config.toml`, which is their source of truth; **Build & Test** is a
copy for people and agents to read. Setup detects commands from the project's
manifests and writes them to `[commands]`, leaving any key that already has a
value untouched:

| Manifest | Detected |
|----------|----------|
| `package.json` | `build` / `test` / `lint` / `format` / `typecheck`, one per script of that name, as `npm run <name>` (`pnpm` / `yarn` / `bun` when `packageManager` or a lockfile says so). The placeholder `test` script written by `npm init` is not counted. |
| `Cargo.toml` | `build` = `cargo build`, `test` = `cargo test`, `lint` = `cargo clippy`, `format` = `cargo fmt`; `typecheck` = `cargo check` and `test_scoped` = `["cargo", "test", "{target}"]` when it is no workspace |
| `pyproject.toml` | `test` = `pytest` when pytest is configured or listed as a dependency; `lint` = `ruff check .` and `format` = `ruff format .` likewise for ruff, `typecheck` = `pyright` when pyright is a dependency, and `test_scoped` = `pytest {targets}` with pytest (prefixed with `uv run` / `poetry run` when the project has that lockfile) |

For `package.json`, `test_scoped` is set when the `test` script is `vitest run`, or `jest` with nothing
but flags such as `--ci`: only then what is added to it is sure to name test files.
Setup shows what each value rests on, and which commands of `verify run` are still not set.

When several manifests offer the same key, the first in this order wins. `test_scoped`, and a `typecheck`
that is not a script, are not guessed when the directory may hold several projects (two kinds of
manifest, workspaces, `nx.json`, `turbo.json`, ...) or a JVM build, nor `test_scoped` when `test` is your own.
`install`, `smoke` and `audit` are never guessed. Any other project layout
(a `Makefile`, Gradle, ...) is not an error: nothing is detected, every field is
marked, and you write the commands yourself:

```toml
[commands]
test = "make test"
smoke = "./scripts/smoke.sh"
```

`[commands]` is only written to a project that is already initialized
(`handoff_init`). On a project that is not, setup still fills **Build & Test**
with what it detected; run it again after initializing to record the commands.

You can check the current status or remove the hooks:

```bash
handoff-mcp setup --check      # Show hook status and the readiness check
handoff-mcp setup --uninstall  # Remove handoff hooks
```

The hooks fire on every prompt and file edit, which adds a small overhead per
interaction. If you want to stop automatic injection, run
`handoff-mcp setup --uninstall` — the memory tools themselves remain available
for manual use, only the automatic hooks are removed.

See [Automatic injection via hooks](#automatic-injection-via-hooks) for the
manual configuration alternative.

## Quick Start

### First project

The `handoff-getting-started` skill walks you from an empty directory to one
finished task. With the plugins installed (see
[Installation](#installation); the loop commands come with `handoff-task-loop`),
open Claude Code in the directory and say "getting started", or type
`/handoff-getting-started`. Claude then takes you through these steps, telling
you before each one what is about to happen:

| Step | Operation | What you get |
|------|-----------|--------------|
| 1 | Install | The `handoff-mcp` program and the `handoff-mcp` and `handoff-task-loop` plugins |
| 2 | `handoff_init(project_name: "<name>", preset: "beginner")` | A `.handoff/` directory, with the [beginner preset](#beginner-preset-and-onboarding) applied |
| 3 | `handoff-mcp setup` | `CLAUDE.md` with the project sections, and the server entry in `.mcp.json` |
| 4 | `handoff_doctor` | The [readiness check](#readiness-check): what is still missing, and what to do about it |
| 5 | `/brainstorm-loop` | A brainstorm report: what to build and for whom, and a roadmap for it |
| 6 | `/requirement-loop` | Requirements with acceptance criteria for the first item of the roadmap |
| 7 | `/session-loop` | The tasks of that item, implemented and tested by agents, ending in `done` |

Lost on the way? `handoff_next_step` (or `handoff-mcp next-step` in a terminal)
names the one operation to do next; see [Next step](#next-step).

### The session cycle

Adding handoff to work you already do takes only the session cycle:

1. **Initialize** a project:

   The agent calls `handoff_init` with your project name. This creates a `.handoff/` directory:

   ```
   .handoff/
   ├── config.toml      # Project settings
   ├── sessions/        # Session history (JSON files)
   └── tasks/           # Task tree (directories + JSON files)
   ```

2. **Load context** at session start — the agent calls `handoff_load_context`. If `session_guidance` is returned, the agent establishes an active session via `handoff_save_context` with `session_status: "active"` before starting work.

3. **Work normally** — create tasks, track progress, make decisions. The active session persists on disk, so progress survives interruptions.

4. **Save context** at session end — the agent calls `handoff_save_context` to close the active session with handoff data (summary, decisions, blockers, references).

## Managing `.handoff/` in Git

`.handoff/` holds your project's tasks, documents, memory and session history,
which are worth versioning and sharing. It also holds a few machine-local files
(lock files, agent records, timer state, injection caches) that must never be
committed. Pick one of three setups:

| Pattern | How | Good | Watch out for |
|---|---|---|---|
| **A. Independent repo (recommended)** | Add `/.handoff` to the project's `.gitignore`, then run `git init` inside `.handoff/` | `.handoff/` has its own history; project diffs and reviews stay clean; you can commit handoff state as often as you like | One more repository to back up and push |
| **B. Part of the project repo** | Commit `.handoff/` with the project, and add the recommended `.handoff/.gitignore` below | One repo, handoff state versioned together with the code | Frequent handoff commits mix into code history; automatically updated files collide when several people or clones work at once |
| **C. Not tracked** | Add `/.handoff` to the project's `.gitignore` and do not create a repo for it | Nothing to maintain | Local only: no history, no backup, no sharing |

Write the rule without a trailing slash. In a linked git worktree `.handoff` is
a symbolic link to the primary worktree's directory, and `/.handoff/` matches a
directory only, so the link would show up as untracked and could be committed.
A project that already has `/.handoff/` keeps working; change it to `/.handoff`
if you use linked worktrees.

### Recommended `.handoff/.gitignore`

`handoff_init` writes this file. On projects that already exist, handoff-mcp
appends any missing line the first time it writes the matching kind of file
(lines you added yourself are kept, nothing is duplicated, and only
`.handoff/.gitignore` is ever changed — never the project's own repository or
`.gitignore`).

Creating or moving a task takes `.handoff/tasks.lock` for a moment, so that two
handoff-mcp processes never give two tasks the same ID. A program that writes
task directories itself is not covered unless it locks that file too.

Commands that rewrite documents take `.handoff/docs.lock`, so that several
server and CLI processes can share one `.handoff/`. The operating system releases
it when a process exits. On Unix the `.handoff/` directory is locked as well, so
a removed or replaced `docs.lock` does not let a second handoff-mcp process in
(a program that locks only the file, or an older handoff-mcp, is not kept out by
that). If it is held for longer than 20 seconds (set
`HANDOFF_DOCS_LOCK_TIMEOUT_MS` to change that; keep it below the server's
30-second request timeout, or a call reported as timed out may still be applied
once the lock is free), a waiting call fails and names
the file: stop the stuck `handoff-mcp` process and retry; do not delete the file.
A status change (`update_task`, bulk update, claim, release, reclaim) is saved
first, so in that case it succeeds with a `dev_stage propagation failed`
warning, and `handoff_doc_repair_task_ids` recomputes `dev_stage` afterwards. A
call that also changes requirement links fails without writing anything.

Some reads can fail this way too: `handoff_trace_report` and
`handoff_trace_slice` wait for the lock when they have something to write (a layer
document edited by hand to sync, for example) and fail if it stays held; with
nothing to write they do not take it. So does `handoff_trace_lint` with
`action: "nfr_check"` (CLI: `trace lint --action nfr_check`) when it first has to
rebuild a missing `docs/_trace_report.json` and a document needs that sync. `handoff_doc_req_status` never fails for the lock: it waits at
most 5 seconds (less if `HANDOFF_DOCS_LOCK_TIMEOUT_MS` is lower) to refresh
`docs/_requirements_summary.json`, and when it cannot take the lock or write the
file it answers anyway with a `DIAG-R003` warning saying that the file was not
refreshed. A
`HANDOFF_DOCS_LOCK_TIMEOUT_MS` that is not a number is reported once on standard
error and the 20-second default is used.

A program that cannot lock files itself can hold this lock through
[`handoff-mcp doc lock --hold`](#holding-the-documents-lock-from-another-program).

```gitignore
# Lock files used to serialize concurrent writers (tasks, agents, test runs, brainstorm).
*.lock
# One record per running agent / window; only meaningful on this machine.
/agents/
# Timer state shared with the editor extension on this machine.
/timer/
# Per-session "already injected" records of handoff_memory_query.
/memory/injected/
# Per-session "already injected" records of handoff_doc_query.
/docs/injected/
# Search index of handoff_doc_query, rebuilt from the documents.
/docs/index_cache/
# Derived cache, rebuilt from the documents and tasks.
/docs/_task_ids_rebuild.json
# Derived cache, rebuilt from the documents.
/docs/_requirements_summary.json
# Derived output of handoff_trace_report.
/docs/_trace_report.json
# Derived cache of the latest recorded test results.
/runs/_latest.json
# Derived index of the trace baselines (the baseline records themselves are tracked).
/trace/baselines/_index.json
/trace/suspect_summary.json
# Generated PDFs and their Typst sources.
/exports/
# Transient mermaid render cache used by PDF export.
.mermaid-cache/
# Chart file channel: requests, responses, and rendered output.
/charts/
/verify/
```

### What to track

| Track | Do not track |
|---|---|
| `config.toml` | `*.lock` files |
| `tasks/` (task records) | `agents/`, `timer/` |
| `docs/` (your documents) | `docs/injected/`, `docs/index_cache/`, `memory/injected/` |
| `memory/` (saved memories) | The derived files listed above |
| `sessions/`, `events.jsonl`, `time_log.jsonl` | `exports/` (generated PDFs; handoff-mcp warns until it is ignored) |
| `runs/`, `test_runs/`, `trace/baselines/` (records) | |
| `brainstorm/`, `referrals/`, `reports/` | |

### If lock files or caches are already tracked

Untrack them once (the files stay on disk), then commit:

```bash
git -C .handoff rm -r --cached --ignore-unmatch -q -- '*.lock' agents timer memory/injected docs/injected docs/index_cache
git -C .handoff commit -m "Stop tracking machine-local handoff files"
```

This works for pattern A and pattern B alike.

### Sharing `.handoff/` across clones or people

- Do not use a script that runs "add everything, commit and push" on a timer:
  it sweeps automatically updated files into the commit and is the usual cause
  of conflicts.
- Run `git pull --rebase` before every push, and do not use `--force`.
- Keep every clone on the same handoff-mcp version. A binary from v0.47.2 or
  earlier that works on the same `.handoff/` rewrites files in the old shape:
  it can drop the session `continues` link and write back the memory usage
  counters (`hit_count`, `last_referenced_at`) that newer versions removed.

### Very long task directory names

Task directories are named `{task_id}-{slug}`. Since v0.47.3 the slug is capped
at 120 bytes, but older versions could create names longer than the 255 bytes
most filesystems allow (typically from long titles written in multi-byte
characters, created on a filesystem that counts characters rather than bytes).
Git can then fail to check such a directory out on Linux, and copying `.handoff/`
to another filesystem can fail the same way. `handoff_load_context` reports
the number of affected directories and one example in its `warnings`.

Rename each one to a shorter name that keeps the `{task_id}-` prefix; a task is
found by that prefix, and the task file inside is unchanged:

```bash
git -C .handoff mv 'tasks/t12-<very long name>' tasks/t12-short-name
```

For a subtask, rename the directory inside its parent's directory the same way.

## Tools

### Core Session Management

| Tool | Purpose |
|------|---------|
| `handoff_init` | Initialize `.handoff/` directory for a project (`preset: "beginner"` starts with the [beginner preset](#beginner-preset-and-onboarding)) |
| `handoff_load_context` | Load session context, tasks, and git state at session start |
| `handoff_save_context` | Save session state — establish an active session or close it with handoff data |
| `handoff_update_session` | Incrementally update active session (toggle checklist, add decisions/notes/pointers) |
| `handoff_list_sessions` | List all sessions (open/active/paused/closed) with summary info |
| `handoff_get_session` | Get full detail of a specific session by ID |
| `handoff_fork_session` | Fork a new session from an existing one with context inheritance |
| `handoff_merge_sessions` | Merge multiple sessions into one with conflict detection |

### Task Management

| Tool | Purpose |
|------|---------|
| `handoff_list_tasks` | List tasks with filters (status, assignee, milestone, priority, label) |
| `handoff_get_task` | Get full task details (notes, done_criteria, schedule, etc.); `include_orphan: true` adds `orphan` (whether the task has no requirement link, by the `task_orphan` rule) |
| `handoff_update_task` | Create, update, or move tasks; supports `notes_append` for safe incremental notes, `requirement_ids` for linking to requirement SubItems, `plan_items` for the plan items it belongs to (ids of plan items given in `requirement_ids` are handled the same way and leave the requirement links alone when nothing else is named), and `origin_task_id` on creation; a new task is [put on the roadmap](#putting-new-tasks-on-the-roadmap) |
| `handoff_check_criterion` | Toggle a single done_criteria item by index |
| `handoff_log_time` | Log hours worked — adds to `actual_hours`, deducts from `remaining_hours` |
| `handoff_bulk_update_tasks` | Update multiple tasks in one call (status, schedule, assignee, priority) |
| `handoff_task_checklist` | Unified view of a task's done_criteria and linked verification matrix items |

### Metrics & Scheduling

| Tool | Purpose |
|------|---------|
| `handoff_get_metrics` | Project metrics: completion %, effort, overdue, budget, milestones |
| `handoff_snapshot_metrics` | Save today's metrics snapshot (schema v2: metrics plus the task list `{id,title,status,assignee,priority}`) to `.handoff/metrics_snapshots/<YYYY-MM-DD>.json` (also taken automatically by `handoff_save_context`, once per day, overwriting) |
| `handoff_get_metrics_snapshot` | Restore the task state as of the end of a past UTC day (`date`): the v2 snapshot of that day when no later change touched it (exact), else the nearest snapshot at or before the day plus replayed `task.status_changed` events, else an estimate rewound from the current tree. Estimates (`exact=false`) cannot recover tasks created after the base snapshot that never changed status, nor later title/assignee/priority edits; gaps are listed in `warnings`. v1 snapshots carry no task list |
| `handoff_get_capacity` | Work capacity for a date range, respecting calendar and assignee config |
| `handoff_auto_schedule` | Auto-schedule tasks based on dependencies, estimates, and capacity |
| `handoff_events` | Query event history from `.handoff/events.jsonl` (task/session/timer events) |

### Configuration & Team

| Tool | Purpose |
|------|---------|
| `handoff_get_config` | Read project configuration (full TOML as JSON) |
| `handoff_update_config` | Update config: settings, calendar, assignees, effort budget, gantt view, commands, onboarding; or apply a preset (`preset: "beginner"`) |
| `handoff_next_step` | Tell which of ten states the project is in (`not_initialized` ... `all_done`) and the one operation to do next. Read-only. Not `handoff_trace_next`, which lists verification items. See [Next step](#next-step) |
| `handoff_doctor` | Diagnose whether the project is ready for agent-driven work (handoff initialized, MCP registered, `CLAUDE.md` sections filled in, `[commands]` defined and succeeding, no secrets file tracked by Git, dependency audit passing). Never runs commands: returns `commands_to_run` and judges the `results` you report. See [Readiness check](#readiness-check) |
| `handoff_release_check` | Pre-release check of a milestone: tasks done, no open bugs, requirements verified, tests / smoke / dependency audit passing, no secrets file tracked by Git, and the items a person confirms. Never runs commands: returns `commands_to_run`, judges the `results` you report and records them with the confirmations. See [Release check](#release-check) |
| `handoff_list_assignees` | List team members with task counts and effort stats |
| `handoff_add_assignee` | Add a team member (`[assignees.<key>]`) |
| `handoff_update_assignee` | Update a team member's fields (partial; null clears a field) |
| `handoff_remove_assignee` | Remove a team member and unassign them from every task |
| `handoff_list_milestones` | List milestones (`[milestones.*]`) |
| `handoff_add_milestone` | Add a milestone (date, color, description) |
| `handoff_update_milestone` | Update a milestone (partial). With `[onboarding] release_guard`, a move to `released` consults the release check (see [Release guard](#release-guard)) |
| `handoff_remove_milestone` | Remove a milestone |
| `handoff_update_calendar` | Patch the project `[calendar]` (work hours, closed days, `day_hours`, schedule_mode) |
| `handoff_update_labels` | Set the project-level label vocabulary |
| `handoff_start_project` | Set `started_at` and optionally shift all task dates to the project start |

These CRUD tools and the VSCode extension write the same `config.toml`, so the
GUI and the MCP server stay in full parity. All writes are atomic (temp-file +
rename) so a concurrent reader never sees a partially-written file.

### Cross-Project

| Tool | Purpose |
|------|---------|
| `handoff_dashboard` | Overview of all handoff-enabled projects |
| `handoff_import_context` | Bulk import tasks and session data from documents |
| `handoff_refer` | Send a cross-project referral (bug, improvement, request) |
| `handoff_list_referrals` | List incoming referrals from other projects (summaries only) |
| `handoff_get_referral` | Fetch one incoming referral in full — details, suggested tasks, done_criteria, context |
| `handoff_update_referral` | Update referral status (open → acknowledged → resolved) |

### Timer Coordination

| Tool | Purpose |
|------|---------|
| `handoff_timer_start` | Start tracking time for a task. Handed to a running VSCode extension up to v0.18.5, which has a timer of its own; later ones have none |
| `handoff_timer_stop` | Stop the timer and log elapsed hours to `actual_hours` (also handed to such an extension) |
| `handoff_timer_get_time` | Get current timer state (elapsed, authority, projected total) without stopping |

### Brainstorming

| Tool | Purpose |
|------|---------|
| `handoff_brainstorm_start` | Start a brainstorm session — creates the session state, a deliberation-log doc and a report doc, and initializes the coverage tracker |
| `handoff_brainstorm_turn` | Record one dialogue turn — appends to the log, mirrors decisions into the report, updates coverage |
| `handoff_brainstorm_status` | Read the current phase, turn count, coverage, decisions and open questions (restores a session after a restart) |
| `handoff_brainstorm_finalize` | Write the final report, mark the log complete and close the session |

### Project Memory

| Tool | Purpose |
|------|---------|
| `handoff_memory_save` | Save a durable project memory (lesson/rule/convention/gotcha); detects exact and near-duplicate memories and hands near-duplicates back for AI-driven merge |
| `handoff_memory_query` | Return the memories most relevant to the current prompt/file (BM25 + scope-path boost); with a `session_id`, suppresses repeats already injected this session |
| `handoff_memory_delete` | Delete a memory by id (full id or unique prefix) |
| `handoff_memory_cleanup` | Housekeeping that deletes and rewrites no memory by default: returns near-duplicate clusters and old memories (by `updated_at`) as review candidates, gc's old injection sidecars; exact duplicates are merged only with `apply_exact_merges=true` (logged as `memory.merged`) |
| `handoff_memory_strip_usage_stats` | Opt-in migration (CLI: `handoff-mcp memory strip-usage-stats [--apply]`): remove the obsolete `hit_count` / `last_referenced_at` keys from existing memory files; dry-run unless `apply=true`, counts only |

For usage best practices (granularity, scope_paths, conflict handling, cleanup), see `skills/handoff-memory/SKILL.md`.
See [Project Memory](#project-memory-1) below for what it is and how to wire automatic injection.

### Multi-Worktree

| Tool | Purpose |
|------|---------|
| `handoff_overview` | Cross-worktree project overview — agents, claim matrix, worktree map |
| `handoff_claim_task` | Acquire an exclusive agent lock on a task (prevents concurrent work) |
| `handoff_release_task` | Release an agent lock on a task |
| `handoff_reclaim_task` | Forcibly reclaim another agent's task lock |
| `handoff_list_agents` | List registered agents and their claimed tasks |
| `handoff_worktree_merge` | Merge the branch of a worktree into the branch of the primary worktree, [losing nothing](#merging-worktree-branches). CLI: `handoff-mcp worktree merge --branch <branch> --into <branch> [--dry-run]` |

#### Merging worktree branches

`handoff-mcp worktree merge --branch worktree-agent-x --into develop` (MCP:
`handoff_worktree_merge`) merges a local branch into the branch that the primary
worktree has checked out. Git on its own overwrites ignored files without a
word, so everything is checked before the first change. A check that fails
changes nothing, prints `status: "refused"` with a reason and the files in the
way, and the command exits 1:

| Reason | What is in the way |
|---|---|
| `default_branch` | `--into` is a default branch (`main`, `master`, `init.defaultBranch`, a remote's default, or a remote that does not tell). Pass `--allow-default-branch` only after approving that merge |
| `not_checked_out` | The primary worktree has another branch checked out |
| `in_progress` | An unfinished merge, rebase, cherry-pick and the like, or another merge with this tool (waited for up to 10 seconds) |
| `uncommitted` | Staged changes, or uncommitted changes of files the merge writes, also those hidden by `skip-worktree` or `assume-unchanged` |
| `branch_uncommitted` | The worktree of the branch has uncommitted or untracked files |
| `untracked_in_the_way` | Ignored or untracked files, or the files of a submodule, would be overwritten or deleted |
| `same_name_on_disk` | The merge changes only upper and lower case (or the Unicode form) of a file name, and this disk does not tell the two names apart. Rename in two steps, through a different name |
| `commit_missing` | The branch does not hold the commit given with `--commit` |
| `conflict` | The files that conflict |
| `cannot_compute` | The result cannot be computed beforehand (git older than 2.38, or no common commit) |

The merge always makes a merge commit and runs your hooks; nothing is stashed,
reset, forced or pushed. Afterwards the worktree of the branch and the branch are
removed when the worktree is under `.claude/worktrees/`, is not locked, and
holds nothing but build output (ignored directories such as `node_modules`,
`target`, `dist` or `.venv`) and unchanged copies of your files; otherwise it is
kept and the files are listed. It is also kept when a hook changed the merge
commit, or when the worktree alone knows commits made on a detached HEAD.
`--cleanup false` keeps it always. With a removed worktree its
[slot](#linked-git-worktrees) is freed and the slot directory removed; when that fails,
`cleanup.note` says so and the merge stands.

### Roadmap settings

| Tool | Purpose |
|------|---------|
| `handoff_roadmap` | `action="configure"`: change how the work of one plan document is done. CLI: `handoff-mcp roadmap configure --doc-id <id or slug> --set name=value [--reset name] [--confirmed] [--questionnaire]` |
| `handoff_roadmap` | `action="status"`: the [progress of the plans](#progress-of-the-plans), read-only. CLI: `handoff-mcp roadmap status [--all] [--selector <name>] [--format json\|markdown]` |
| `handoff_roadmap` | `action="next"`: what to do next in a plan, [read-only](#continuing-a-plan). CLI: `handoff-mcp roadmap next [--selector <name>] [--session-id <id>] [--limit N] [--override name=value]` |

The settings are stored in the `roadmap` key of the plan document's frontmatter; the body, the plan items and `content_hash` do not change. Only the settings you name change.

| Setting | Values (built-in default first) | Meaning |
|---------|---------------------------------|---------|
| `found_bugs` | `parallel`, `first`, `after`, `ask` | When to fix the bugs found while working |
| `found_improvements` | `ask`, `parallel`, `first`, `after` | When to do the improvements found |
| `track_mode` | `alternate`, `agents`, `worktree` | How the plan's work and the bugs run side by side |
| `integration_branch` | none, or a branch name | Where `worktree` work is merged |
| `approval` | `per_session`, `per_plan` | What one approval covers |
| `decision_mode` | `board`, `ask` | Proceed on a recommendation and record it on the review board, or ask first |
| `profile` | none, `express`, `standard`, `full`, `elite` | The session-loop profile |

The value in force is the first found in the plan, then `config.toml`, then the built-in default, and every response names its source. `--set profile=null` stores "none", which overrides the config; `--reset profile` removes the setting. Pass `--confirmed` for values the user chose: they are dated, and `approval=per_plan`, `elite`, and `decision_mode=board` over a config that says `ask` apply from a plan only once confirmed. `--questionnaire` records that the user answered the questions about the whole plan. A value that has no effect (`track_mode` without a bugs track, `integration_branch` without `worktree`) is reported as `ROADMAP_SETTING_UNUSED`.

You do not need the setting names: the skills ask about them in plain words when a plan is created (`/requirement-loop`, by hand, or by migration) and before the first run of a plan you have not confirmed, with a recommendation and an "all recommended" answer. Later, say what you want ("fix the bugs first") and only that setting changes. The questions are in [plan-settings.md](skills/handoff/references/plan-settings.md).

A project that keeps the order of its work in a hand-written progress file can ask the agent to move it to a plan document: the order becomes plan items and task order, standing rules, decisions and stop conditions become sections of the plan, and the file is kept ([procedure](skills/handoff/references/plan-migration.md#moving-a-progress-file-to-a-plan-document)).

### Plan scope and approval

A session records which plans it works on, so the next one can go on with them. Pass these to `handoff_save_context` (or `handoff-mcp session save`):

| Argument | CLI | Meaning |
|----------|-----|---------|
| `plan_scope`: `[{doc_id, items}]` | `--plan-scope '<JSON>'` | The plans, highest priority first; `doc_id` may be a slug, and no `items` means the whole plan. An unknown document or item is an error and nothing is saved. `[]` removes the scope. |
| `plan_approval`: `record` or `clear` | `--plan-approval` | `record` after the user approved the scope: keeps the time, the open tasks, the git branch and a hash of each plan's settings and `rules`/`stop` sections. Nothing is recorded while `config.toml` cannot be read. |
| `plan_approval_add`: task ids | `--plan-approval-add t1,t2` | Tasks the user told you to do, added to the approval of their plan while it holds. |
| `track`: `main`, `bugs` or `both` | `--track` | Which side of the work this session did. |

A new session, one made by `handoff_import_context` included, takes over the scope, the approval and the approval's branch of the session it continues, as long as open work is left in the scope; `track` is not taken over, and neither is an approval when the server can only guess which session is continued or when several continued sessions have a scope. Widening the scope clears the approval and narrowing it does not. A fork copies the scope only, a merge unites the scopes and drops the approval, and adopting or resuming a session changes nothing. An import with `skip_session_close` adds its session beside your active one and takes the scope of that one, without its approval.

While open work is left, `handoff_load_context` returns `roadmap_resume`: the scope, the number of unfinished tasks, the track and `approval_valid`. When the previous session is `ambiguous`, it describes the best candidate, whose scope the next save takes over, and `approval_valid` is `false`. An approval is judged per plan: that of a plan stops holding when its settings or `rules`/`stop` sections change, and a plan without `approval=per_plan` has none, whatever the other plans of the scope have. `approval_valid` is `true` only when every plan of the scope has a holding approval.

Every change of an approval is logged as a `roadmap.approved` event. A task remembers the session it was created in (`created_by_session`), and `task.status_changed` events name the session that made the change.

### Continuing a plan

`handoff_roadmap(action="next")` (CLI `handoff-mcp roadmap next`) says where each unfinished task of a plan stands and which to take now. It only reads: nothing is written, and an expired claim is left as it is.

`selector` names the scope, the first of these that matches: a plan's slug or id, a plan item id or a milestone; a word in the title of an active plan; a word in the title of an open item, or its priority (`P0`). Without it, the scope of your session is used, else the one a new session would take over, else the only active plan. When several scopes are meant equally well, the answer is `{"ambiguous": true, "candidates": [...]}` with the remaining tasks and the last progress of each, and the CLI exits with 3 (0 when decided, 1 on error). The CLI has no agent identity, so without `--session-id` it uses only the only active plan.

| Key | What it holds |
|-----|---------------|
| `tracks.main` | The plan's own work, rework, and the bugs and improvements the plan places `first` or `after` |
| `tracks.bugs` | The bugs and improvements the plan runs beside its work (`parallel` or `ask`). Present only when a plan of the scope has one of these |
| `tracks.<track>.resume` | Tasks in progress to go on with: claimed by your session, or by nobody who is still working on them |
| `tracks.<track>.batch` | Tasks to start: at most `limit` (default 5) per track. On `main`, of the first plan item in order; on `bugs`, what `main` depends on first, then by priority. `queued` counts the other startable ones |
| `suggested_track` | With both tracks: the other one than the `track` recorded by the newest session on this scope (`main` when it recorded none or `both`), unless only that one has something to do |
| `waiting` | `review`, `merge` (in review with the label `awaiting-merge`), `user_action` (label `user-action`), `leased` or `other_session` |
| `blocked` | A `blocked` status (with the ids of its open review board items), unfinished or missing dependencies, or a task file that cannot be read |
| `discovered` | Bugs and improvements labelled `triage`, whatever the plan's setting for their kind, with the plan work they `blocks`. Those that no open plan item holds are listed too, with the reason in `off_roadmap`, so a plan is not `complete` while a put-off issue is left |
| `unlinked_items` | Unfinished plan items that lack tasks: they have none, `missing` names requirements they cover that nobody has a task for, or `outside_tasks` names unfinished tasks for these that are not on the item. With `before_batch: true`, make the tasks first (see [Tasks are made when an item is started](#tasks-are-made-when-an-item-is-started)) |
| `item_heads` | With two or more open plan items in the scope: per item, in order, `{doc_id, item, title, task_id, task_title, state, remaining}`, where the task is what `next` offers first for that item alone (of `main`, else of `bugs`; left out when there is none, and `state` says why). A batch holds one item, so this is how the other lanes of a plan show. 10 entries (`item_heads_total` beyond) |
| `state` | `ready`, `merge_needed`, `approval_needed`, `waiting`, `blocked`, `discovered`, `complete`, `closed` or `no_plan` (then `next_step` says what to do about it) |

Also returned: `scope`, `resolved_by`, the `settings` of each plan in force (`--override name=value` changes one for this call), the [sections of guidance](#sections-of-guidance) of each plan document as `guidance`, `remaining` by kind, `approval` and `warnings`. `approval.plans` says for each plan of the scope whether its approval holds (`approval.valid`: for all of them), and `approval.batch_covered` says per track whether an approval covers all of its `resume` and `batch`, which is what decides whether to ask. A batch never mixes covered tasks with tasks of a plan that has no holding approval: it follows its first task. Tasks that the approval of their plan does not cover are left out of `resume` and `batch`, and `approval.unapproved_task_ids` names those that could be started. An override of `approval=per_session` sets the approval aside for that call.

Tasks on `main` come in this order: rework (label `rework`), issues placed `first`, the plan's own work (by plan item `order`, task `order`, priority), then issues placed `after`, which wait until the plan's own work is finished. An issue placed `after` that the plan's own work depends on is treated as `first`. A task is a bug with the label `bug`, an improvement with `found-during-loop` or `review-followup`; the labels `rework` and `mainline` keep it on `main` whatever else it carries.

#### Sections of guidance

A plan document can say how its work is to be done: a heading that is not a plan item, with `- section: rules`, `decisions`, `stop` or `done` in the first bullet list below it. The section runs to the next heading of the same or a higher level, or to the next plan item. `guidance` holds one entry per plan of the scope that has any: `{doc_id, rules, decisions, stop, done}`.

The texts of all plans together hold 8,192 bytes. Beyond that `decisions`, then `done`, then `rules` are cut (in the last plan of the scope first), never `stop`, and the entry lists `truncated_sections: [{section, doc_id, seq}]`: read each with `handoff_doc_get(format="section")`. Saving a plan document with another `section` value warns (`UNKNOWN_PLAN_SECTION`).

### Progress of the plans

`handoff_roadmap(action="status")` (CLI `handoff-mcp roadmap status`) counts the tasks of each plan, so that no status table has to be kept by hand. It only reads.

With `all: true` (`--all`) it answers for every plan that has items, with its `state`: `active`, `closed` (unfinished, but only in completed, released or cancelled milestones) or `complete`. Without it, the scope is chosen as for `next` from `selector` or the recorded one, the items of that scope are reported, and a name that could mean several plans returns `candidates` (CLI exit code 3). `all` and `selector` cannot be used together.

| Key | What it holds |
|-----|---------------|
| `plans[].item_progress` | Plan items `{total, complete}` |
| `plans[].task_progress` | `{done, total}` for `mainline` (rework included), `bug` and `improvement`, so issues found on the way do not lower the progress of the plan's own work. A task of several items counts once |
| `plans[].items[].counts` | `done`, `in_progress`, `review`, `user_action` (label `user-action`, whatever the status, unless done), `todo`, `blocked` |
| `plans[].hours` | `estimate` and `actual`, summed over the counted tasks |
| `plans[].sessions` | The 10 newest sessions that had the plan in their scope: `{id, ended_at, summary, track, done_task_ids}` |
| `off_roadmap` | `{count, task_ids}`: unfinished tasks that no open plan item holds, listed once for the project |

`--format markdown` prints the same numbers as tables.

The `roadmap` object of `handoff_dashboard` and `handoff_get_metrics` (projects with milestones) carries the same numbers for every plan: `plans`, each `{doc_id, slug, title, state, item_progress, task_progress}`, and `off_roadmap`. The `item_progress` of a milestone row counts the items of all plans, not of the last updated one. A plan document that cannot be read is named in `warnings`.

### Putting new tasks on the roadmap

A task created in a project with plan items is put on one of them. The rules are the same for `handoff_update_task` (CLI `task update`) and the paths that create several tasks (below), and are applied in this order:

| `reason` | Where the task goes |
|----------|---------------------|
| `explicit` | The items named in `plan_items` (or in `requirement_ids`), also closed ones (`ROADMAP_CLOSED_ITEM`) |
| `inherited` | The open items of its parent or a task further up; no link is written |
| `origin` | An item of the task named by `origin_task_id` (CLI `--origin-task-id`): the task you were working on when you found this one. Among several, the one in your session's plan scope, then an unfinished one, then the first of one plan; with several plans left, nothing is written |
| `session` | The one open item of the plan scope of your own active session in this worktree, while a plan is active; another agent's session is never used |

`origin` and `session` take no item of a completed, released or cancelled milestone, and an item of a frozen one only for a task labelled `bug` or `rework` (`ROADMAP_FROZEN_SCOPE`). A task without a milestone gets the item's; one with another milestone keeps it (`ROADMAP_MILESTONE_DIFFERS`). `origin_task_id` is stored on the task and cannot be changed later.

The response ends with one line:

```
roadmap_placement: {"placed":true,"items":["PL-002"],"reason":"origin","milestone":"v1.2.0","candidates":[]}
```

When nothing decides, `placed` is `false`, `Info [ROADMAP_UNPLACED]` follows, and `candidates` names up to three items the task may join as `{id, title, doc_id, reason}`. A task labelled `no-roadmap` (itself or a parent), one that only runs tests (every requirement link `executes`) and one created as `skipped` are left alone, and a project without plan items sees no such line.

The other creation paths apply the rules too, parents and origins first:

- `handoff_import_context` (CLI `task import`) takes `plan_items` and `origin_task_id` per task, and judges `session` by your session as it was before the import.
- `handoff_trace_tasks` with `mode="apply"` puts the implementing tasks it creates on the item named in `plan_item`, which it asks for while a plan is active; not the test runs or VRT tasks. It makes no task for a plan item unless `items` names it.
- `handoff_review_resolve` with `escalate` places the `user-action` task, with the item's `task_id` as its origin, and answers with `roadmap_placement`.

The first two sum up all their tasks in `roadmap: {"placed":[{"task_id","items","reason"}],"unplaced":[...]}` (a line of the import's text, a key of the generator's JSON) and name the unplaced ones in a single `Info [ROADMAP_UNPLACED]`.

`[roadmap] auto_place` in `config.toml` is `auto` (default), `suggest` (`origin` and `session` only name their item first among the candidates) or `off` (only `explicit` and `inherited`, without the notice).

**New tasks have to be on the plan.** While a plan is active, `handoff_update_task` refuses to create a task that none of the rules above puts on an item (`ROADMAP_TASK_GATE`, with the candidates), so that no work is filed where nobody looks for it. Name the item in `plan_items`; or label the task `triage` when the user should sort it out, or `no-roadmap` with the reason in `notes` when it belongs to no plan. `[roadmap] task_gate` is `block` (default), `warn` (create it and say `ROADMAP_UNPLACED`) or `off` (create it and say nothing). The command line, the import and the review board are not held back. A task that is put on an item without `notes` or `done_criteria` is answered with `Info [TASK_THIN]`.

### Tasks are made when an item is started

A plan item can say which requirements it is there to carry out:

```markdown
## PL-002 Sign-in
- order: 2
- covers: FR-010, FR-011, NFR-003
```

- `next` and `status` show them as `covers`. A requirement with children stands for its leaves. An item is not complete while one of them has no task (`missing`), unless the requirement is built already, or while an unfinished task for one of them is not on the item (`outside_tasks`).
- Until the item is started, its requirements are not reported one by one: `handoff_trace_next` leaves them out of `create_task`, `write_verification` and `refine`, `handoff_trace_lint` leaves out `unverified`, `unrefined` and `missing_profile_layer`, and both give their number as `awaiting_start`.
- When the item is up, `handoff_trace_tasks(mode="propose", plan_item="PL-002")` gathers the text, acceptance criteria, specs, tests, code and similar tasks of what is missing, for the AI to write one task per deliverable. `mode="apply"`, which makes one task per requirement, needs `allow_bulk: true`.
- An id in `covers` that is no requirement is warned about on save (`PLAN_COVERS_UNKNOWN`). To drop a requirement, take it out of `covers` and say why in the text of the item.
- A task of `resume` or `batch` with `needs_detail: true` has nothing but its title: no notes, no paths, and no criterion written for it.

### User Review Board

A plain Markdown file, `.handoff/review_board.md`, where the AI puts questions for the user to answer by ticking a checkbox or writing a memo. Open it in any editor or Markdown preview.

A task that enters `review` gets an item of its own, except one labelled `awaiting-merge`: its work is finished on a branch and only waits to be merged. Adding that label to a task already in `review` resolves its pending item, as `approved` when you had ticked its confirmation box and as `superseded` otherwise; removing it while the task stays in `review` files an item again. Leaving `review` resolves the item (`done`: `approved`, `in_progress`: `rework`, anything else: `superseded`). This holds for every way the status changes, bulk updates included.

An item counts as answered when its confirmation box (`確認済み`) is ticked or its memo line has text. A design decision (`item_type: decision`) also counts as answered when at least one of its choices (a `- [x] text` line outside code blocks) is ticked. The confirmation box is only the line labelled `確認済み`; any other task-list line belongs to the body. A choice may be nested and may start with `-`, `*`, `+` or a number.

A decision can say which choice the AI advises, and that the work already goes on with it: `handoff_review_add` takes `recommended` (one choice in full, or the start of exactly one, such as `Option A`; the full choice is written) and `provisional: true` (needs `recommended` and no ticked choice). Both become attribute lines (`- recommended:`, `- provisional: true`) and are only for `item_type: decision`. `handoff_review_list`, `handoff_review_read` and the answered items of `handoff_load_context` report them with `recommended_selected`: `true` when only the recommended choice is ticked, `false` when something else is, `null` when nothing is ticked or the recommendation names no single choice. `review_board.provisional_pending_count` counts the provisional decisions still waiting for you, and the [release check](#release-check) names them.

Images are given relative to the project directory, or as absolute paths (`image_paths`, and `expected_image`, `actual_image`, `diff_image` for a comparison). A file that is missing, outside the project, larger than 10 MB or not a PNG, JPEG, GIF, WebP or SVG is refused. An image outside `.handoff/` is copied to `.handoff/review_board_assets/`, which Git ignores, so the item still shows it after the original has changed.

| Tool | Purpose |
|------|---------|
| `handoff_review_init` | Create the board with the default categories (an existing board is left untouched) |
| `handoff_review_add` | Append an item (`### title <!-- rb-id: R-NNN -->`, attribute lines, body, checkbox, memo line) to a category |
| `handoff_review_list` | List the items with their status and a pending/answered summary; filters by status, assignee and category |
| `handoff_review_read` | Read one item, by id or position: body, status, memo, image paths and `content_hash` |
| `handoff_review_update` | Change one item (body, priority, assignee, confirmation box, memo, images, comparison images) under its `content_hash` |
| `handoff_review_resolve` | Move one item to `review_board_decisions.md` with the decision taken (`escalate` turns it into a `user-action` task) |

### Document Management

| Tool | Purpose |
|------|---------|
| `handoff_doc_save` | Create or update a document (auto-splits into sections) |
| `handoff_doc_get` | Read a document — full, meta, or single section |
| `handoff_doc_list` | List/search documents with BM25 and filters |
| `handoff_doc_delete` | Delete a document; unlinks from tasks |
| `handoff_doc_reassemble` | Reconstruct original Markdown from sections, with drift detection |
| `handoff_doc_export` | Export documents as PDF via Typst (built into release binaries; a plain `cargo build` uses the Typst CLI) (`doc_id` / `doc_ids` / `scope` filter by layer, doc_type, milestone, tags, task_id, `bundle`, `output_dir`, `template`, `include_toc`); `handoff_report` takes `format: "pdf"` too |
| `handoff_doc_update_section` | Replace a single section by seq (optimistic locking) |
| `handoff_doc_tree` | Walk family tree (ancestors/descendants/related) |
| `handoff_doc_graph` | Visualize inter-document relationships with optional verification status |
| `handoff_doc_trace` | Trace a document's lineage or dependency chain |
| `handoff_doc_query` | Context injection — staged full/outline, hook-driven |
| `handoff_doc_verify` | Verification matrix: generate, check, check_all, skip, uncheck, sync, set_refs, add_item, set_dev_stage, set_priority, backfill_stable_ids |
| `handoff_doc_verify_status` | Verification progress summary with optional per-section details |
| `handoff_doc_req_status` | Requirements progress across documents (by status / priority / category, coverage, per-task coverage) |
| `handoff_doc_req_list` | List individual requirements with filters (priority, dev_stage, category, tests, task), sorting and paging |
| `handoff_doc_req_import` | Turn a Markdown requirement tree into requirement items with stable IDs and priorities (dry-run first) |
| `handoff_doc_req_scan` | Suggest code/test references for requirements by scanning source files for requirement IDs |
| `handoff_doc_req_impact` | Find requirements affected by changed files (or the current git diff) |
| `handoff_doc_analyze` | Read-only heuristic scan (import step 1) |
| `handoff_doc_import` | Atomic bulk write after analysis (import step 3) |
| `handoff_trace_record` | Record one execution batch (pass/fail/blocked/…) against layer-document items, as a new file under `.handoff/runs/` |
| `handoff_trace_report` | V-model coverage/gap report across every layer document, task links, and recorded runs; also refreshes `.handoff/docs/_trace_report.json` for editor integrations |
| `handoff_trace_slice` | Neighborhood view around one task or item (up/down/both the requirement↔verification graph), for progressive-disclosure traversal |
| `handoff_trace_history` | Every recorded execution result for one item, newest first |
| `handoff_trace_baseline` | Snapshot the current trace graph's coverage, list/diff past baselines |
| `handoff_trace_delta` | Change-proposal (delta) lifecycle: create/list/apply/reject a pending bundle of ops for human review |
| `handoff_trace_ingest` | Parse `cargo test --format json` JSONL output and record each matched test's result via `trace_record` |
| `handoff_trace_scaffold` | Generate one verification-layer item per acceptance-criteria bullet of a source item |
| `handoff_trace_suspect` | List/clear/baseline the 3 suspect kinds a link/task/result falls into when its upstream definition changed |
| `handoff_trace_impact` | Read-only impact analysis for a proposed change — never writes anything |
| `handoff_trace_lint` | Read-only lint over the whole trace graph (structure, tailoring, drift, format rules) |
| `handoff_trace_matrix` | Read-only coverage/gap matrix for one or more layer documents |
| `handoff_trace_tree` | Read-only nested view of the requirement tree (decomposition DAG) with per-node state and sub-tree roll-up; filter / depth / fields; CLI `trace tree --format json|text` |
| `handoff_trace_next` | Read-only prioritized worklist of V-model items/tasks still needing attention |
| `handoff_trace_test_run` | Test run definitions and dynamically-computed progress (create/record/progress/list) |
| `handoff_trace_propose` | Read-only suggestion of existing V-model items covering a task, plus a ready-to-review template for a new one |
| `handoff_trace_tasks` | Gather what is needed to write the tasks of requirements nobody implements yet (`propose`), or make one task per item (`apply`) |
| `handoff_trace_update` | Bulk-mutation entry point over several op kinds (upsert_item, link, unlink, suspect clear, approval, …) in one call |

Documents live in `.handoff/docs/` as single `_doc.<slug>.md` files (YAML
frontmatter + body). Large Markdown is split into sections on save;
`handoff_doc_reassemble` reconstructs the original with drift detection, and
`handoff_doc_query` feeds staged (outline-first, then full-text) context to
the agent — the same mechanism that powers the hook-driven injection described
below. `handoff_doc_verify` provides a verification matrix for tracking
per-section review status, implementation/test references, and staleness
detection after spec changes. `action: "uncheck"` returns a verified or skipped
section or item to `pending` (a freeform item is addressed by `label`), and `set_priority` with `priority: null` (CLI:
`--priority null`) clears a priority:

```sh
handoff-mcp doc verify --doc-id auth-spec --action uncheck --fragment-seq 2
handoff-mcp doc verify --doc-id auth-spec --action uncheck --label "Visual check"
handoff-mcp doc verify --doc-id auth-spec --action set_priority --sub-item-id C01-FR-101 --priority null
```

**Task links.** `handoff_doc_save(task_ids: [...])` replaces the whole set of
tasks a document is linked to. `add_task_ids` and `remove_task_ids` change
single members instead and are applied to the stored set under the documents
lock, so concurrent calls all take effect:

```sh
handoff-mcp doc save --doc-id doc-... --add-task-ids t2
handoff-mcp doc save --doc-id doc-... --remove-task-ids t1,t3
```

They cannot be combined with `task_ids`, and the same ID in both lists is an
error. Adding an ID that is already linked, or removing one that is not, changes
nothing. Adding an ID that the document lists although the task has no link back
writes that link. `handoff_doc_import(task_ids)` writes nothing when one of the
tasks cannot be read or written, and leaves an ID naming no task out of the
documents with a warning.

Before writing anything, `doc save` checks that every task whose link it would add
or remove (with `task_ids` too) can be read and written, and that the document can:
otherwise the call fails and nothing changes. `doc delete` unlinks every task it
can and names the others in `warnings`.

`task_ids`, `tags` and `scope_paths` replace the stored list and must be arrays
of strings; anything else is rejected without writing. On the CLI one value or a
comma list works (`--task-ids t1`, `--tags a,b`), a blank value is an error, and
`'[]'` clears the list.

**Requirements traceability.** Requirement items (sub-items of the verification
matrix) carry a stable ID (e.g. `C01-FR-101`), priority (P0–P3), development
stage (`not_started` → `in_progress` → `implemented` → `tested` → `verified`)
and code/test references. Link a task to requirements with
`handoff_update_task(task={id, requirement_ids: [...]})`; the link is recorded on
both sides (with an `implements`/`executes` role), and the development stage
follows the linked `implements` tasks' status automatically: all of them
`done`/`review` gives `implemented`, all `todo`/`blocked` gives `not_started`,
and any mix gives `in_progress`. `skipped` tasks and `executes` links are not
counted. The stage moves in both directions whenever a link, a role or a task
status changes through an MCP tool or the CLI; a requirement with no counting
task keeps its value, and `tested`/`verified` are only set by hand. Progress is
summarized in `.handoff/docs/_requirements_summary.json`, which the VS Code
extension reads.

**Plan lifecycle automation.** Save a document with `doc_type="plan"` (or let
the server infer it from keywords in the slug/title/tags) to enable cascade
notifications: `scaffold_suggestions` lists requirements not yet linked to any
task, `schedule_stale` signals when `handoff_auto_schedule` should be re-run,
`orphaned_tasks` reports tasks that lost all requirement links after a
requirement was removed, and `baseline_suggestions` (from `trace_suspect
clear`) recommends schedule baseline updates. These are suggestions only —
the server never applies side effects automatically. See the `handoff-docs`
skill's "Plan Lifecycle Notifications" section for the full workflow.

**V-model layer documents.** Pass `layer` to `handoff_doc_save` (one of
`requirement`/`basic_spec`/`detailed_spec`/`acceptance`/`system_test`/
`unit_test`) to turn a document's Markdown body into the source of truth for
its requirement/verification items — every save re-parses ID-prefixed
headings (`REQ-001`, `SPEC-012`, `AT-001`, …) with `refines`/`verifies`/
`priority`/`method`/`test` attributes into the verification matrix. Record
execution results with `handoff_trace_record`, then get a full
coverage/gap report (`handoff_trace_report`) or a neighborhood slice around
one task/item (`handoff_trace_slice`). See the `handoff-requirements` skill for templates and authoring rules,
and the `handoff-trace` skill for the workflow.

## V-model Traceability (optional)

handoff-mcp can track requirements/design/test coverage as a V-model: six
built-in layers (`requirement`/`basic_spec`/`detailed_spec`/`acceptance`/`system_test`/`unit_test`),
linked by `refines`/`verifies`, with lint, suspect/reverify tracking, and
baseline diffs. This is entirely separate from the simpler `doc_req_import`
freeform-SubItem workflow described above — **the two are not combined on a
single document** (to move imported requirements into a layer document, see
the `handoff-trace` skill's `references/migration.md`).

To get started:

1. Pick a profile — `handoff_update_config(updates: {"trace.profile": "standard"})`,
   or add it to `.handoff/config.toml`:
   ```toml
   [trace]
   profile = "standard"
   ```
2. Save a document with `handoff_doc_save(slug="...", title="...", layer="requirement", body="...")`
   — the body's headings (e.g. `### REQ-001 <title>`) become items automatically.
3. Use `handoff_trace_lint` to check structural issues, `handoff_trace_matrix`
   for a coverage table, `handoff_trace_next` for a prioritized worklist, and
   `handoff_trace_report`/`handoff_trace_slice` for derivation graphs.

**Requirement tree.** Within one layer, items can be decomposed to any depth
with `- parent: <id>[, <id>...]` (several parents form a DAG), ordered with
`- order:` / `- order@<parent>:`, and typed with `- kind: leaf|group|decision|select`.
Children of a `decision` (2-way) or `select` (N-way) carry their branch label
in `- condition: <label>` / `- condition@<parent>: <label>`. Intermediate nodes
roll up their leaves' verification and progress; `handoff_trace_tree` (CLI
`trace tree`) shows the nested view, and lint reports structural and
missing-label problems.

**Orphan tasks.** Once a project has a layer document other than a plan, every
task is expected to trace back to a requirement (a link to a plan item does not
count). `handoff_trace_lint` reports a task with no
requirement link as a `task_orphan` warning, with its `task_id`, `title` and a
`suggested_action`: link it with `handoff_update_task(task: {id,
requirement_ids: [...]})`, or add the label `no-trace` when it is deliberately
outside traceability. A `skipped` task, a `no-trace` task, and a parent task
whose leaves are all linked, `no-trace` or `skipped` are not reported. Switch
the rule off with `[trace.lint.rules] task_orphan = "off"`.

| Lint rule | Default | Reports |
|-----------|---------|---------|
| `task_orphan` | warning | a task with no requirement link (see above) |
| `task_off_roadmap` | warning | an unfinished task that no open plan item holds, in a project with an active plan (label `no-roadmap` what belongs to no plan). A task put off with the label `triage` is reported also without an active plan, and also with `no-roadmap` |
| `task_unlinked` | warning | a task that links a layer document but none of its items |
| `dev_stage_drift` | warning | a requirement whose recorded `dev_stage` differs from what its tasks derive (see below) |
| `done_not_run` | info | a basic-spec or verification item whose linked tasks are all `done` but that has no recorded result (see below) |

The full rule table is in the `handoff-trace` skill (`references/lint-rules.md`).

**`dev_stage` and verification state.** The two are recorded separately:

- `dev_stage` comes from tasks: the non-`skipped` tasks linked with role
  `implements`. All `done` / `review` is `implemented`, all `todo` / `blocked`
  is `not_started`, anything else is `in_progress`. `review` also counts as
  `implemented`. `tested` and `verified` are set by hand and never overwritten.
- Verification state comes from run results, recorded with
  `handoff_trace_record`, `handoff_trace_ingest` or `handoff_trace_test_run`.
  Finishing a task records no result, so an item stays `not_run` until one is
  recorded. `done_not_run` lists the basic-spec, acceptance, system-test and
  unit-test items in that situation.

Status and link changes made through handoff-mcp keep `dev_stage` up to date.
It is derived from the tasks' links, not from the `task_ids` stored on the
requirement, so editing that list by hand changes no `dev_stage`
(`task_ids_drift` reports the list). Task files edited by another tool, a
requirement moved to another document, or a failed document write can leave
`dev_stage` behind: `dev_stage_drift` reports that, and
`handoff_doc_repair_task_ids` fixes both. A moved requirement can only be
repaired if it was added to the new document before it was removed from the old
one: removing it while no other document defines it deletes the tasks' links,
and nothing can restore them (link the tasks again). When several documents
define the same ID, each counts only the tasks whose link targets it. Preview first with `dry_run: true`
(CLI: `handoff-mcp doc repair-task-ids --dry-run`), which returns the
`dev_stage_changes` a real run would make and writes nothing. `task_id` (CLI:
`--task-id t1,t2`) limits the repair to the `dev_stage` of the requirements
those tasks link, for tools that change task files themselves.

**Unreadable tasks.** A corrupt task file, or a task directory without read
permission, does not stop `dev_stage` updates elsewhere. The warnings name what
could not be read. A requirement whose stored `task_ids` include a task that was
not found while something is unreadable may depend on it, so it keeps its value
and is reported; status changes, `handoff_doc_repair_task_ids` (which also keeps
those `task_ids`) and the `dev_stage_drift` rule all follow this. Limit: the
`task_ids` are the only record of what a hidden task links. A link written into
a task file by hand, or a requirement first synced from its document while the
task was unreadable, is not listed there, and such a requirement is derived from
the readable tasks alone; fix the named files, then run the repair.
`trace lint` answers around an unreadable task only when asked for this rule
alone (`--rules dev_stage_drift`); other rules need every task and fail. Such a
run lists what it found and still exits 2 (`exit_code` 2), whatever `fail_on`
says, so that a CI gate does not pass over requirements nobody checked. With
`--format text` the reasons are printed on standard error. A `_task.<status>.json`
file with a status handoff-mcp does not know counts as unreadable, not as no
task: addressing that task by ID fails and names the file, and its parent cannot
be moved to `done` or `skipped`.

**Unreadable documents.** A document that cannot be read may define an ID that
another document defines too. While a task links such an ID in a document that
was not read (or no longer exists), and only one readable document defines it,
that copy is left as it is and a warning names it: status and link changes, the
repair and its dry run, the self-repair of `trace report`, and `dev_stage_drift`
all follow this, and a lint run that could not judge a `dev_stage` exits 2.
So does any run narrowed with `--rules` that leaves out `frontmatter_invalid`,
the rule that reports such a document: what is in it was not checked. This
includes `--changed-only`, which runs two other rules by default.
Removing such a link is refused too: saving a document without the requirement,
`requirement_ids` and `plan_items` of `handoff_update_task` and `unlink` of `handoff_trace_update`
keep it and say so (the rest of the call applies). A new link to such an ID,
from the same task or another, is refused the same way (`requirement_ids` and
`link` of `handoff_trace_update`), and neither satisfies `orphan_guard` nor
counts for `done_guard`; a refused removal likewise leaves the link for both
guards to judge. A task that already links the readable copy is not refused,
and a `link` that names a role for a task linking the unread copy changes the
role and leaves the target. Any other link made while a document is unreadable
is made, with a warning that whether that document defines the ID too could not
be checked.

`[trace] orphan_guard` decides what happens when such a task is moved to
`review` or `done` with `handoff_update_task` or `handoff_bulk_update_tasks`:

| `orphan_guard` | Effect |
|----------------|--------|
| `warn` (default) | the change applies and the response carries a `Warning [ORPHAN_TASK]: ...` line |
| `block` | the call is rejected and nothing is changed, unless `force: true` is passed |
| `off` | no check; the response is the same as without the guard |

It uses the same rule as `task_orphan`, so a `no-trace` task, a parent traced
through its children, and every task of a project without a layer document
other than its plans are
never affected. Set it with `handoff_update_config(updates: {"trace.orphan_guard": "block"})`;
any other value is rejected.

`handoff_get_task(task_id, include_orphan: true)` answers the same question for
one task: its response then carries `orphan: true` or `false`. The task-loop
plugin's session-closer uses it: a task that still has no requirement link at
the end of a `/session-loop` session is closed as `review` instead of `done`,
with a `Requirement link missing: ...` note, and every developer report says in
its `### Requirements addressed` section which requirements the work addressed,
or why none applies.

The periodic reports of `handoff_report` (`daily`, `weekly`, `monthly`,
`quarterly`, `yearly`) end with an **Orphan Tasks** section: how many such
tasks the project has, and the id, title and status of each. It lists the
tasks `task_orphan` reports, as they are when the report is generated. With no
orphan task the section is left out altogether, so those reports are unchanged.
The other report types (`verification`, `inspection`, `effort`, `milestone`,
`defect`, `completion`) never carry it. A project template gets the section
with `{{> orphan_tasks}}`; pass `data: {"orphan_tasks": null}` to leave it out
of one report.

Full guide: the **`handoff-trace`** skill (overview, setup, workflow, and
references for every trace tool, config key and lint rule, plus a runnable
end-to-end walkthrough) and the **`handoff-requirements`** skill (how to write
items, templates, requirement trees).

### Task Data Model

Tasks are stored as a directory tree with status encoded in filenames:

```
tasks/
├── t1-implement-auth/
│   ├── _task.done.json
│   ├── t1.1-design-schema/
│   │   └── _task.done.json
│   └── t1.2-write-handlers/
│       └── _task.in_progress.json
└── t2-deploy-staging/
    └── _task.blocked.json
```

Statuses: `todo` | `in_progress` | `review` | `done` | `blocked` | `skipped`

**Task IDs and parent-child relations** (`handoff_update_task`):

- A task created with `parent_id` may be given any `id`; it does not have to be
  in dot form (`t1.2`).
- For the parent-child relation the directory nesting is the source of truth,
  not the ID. `move_to` moves a task and keeps its ID.
- `parent_id` given and `id` omitted produces a dot-form id under that parent
  (`t1.1`, `t1.2`, ...).
- A dot-form id that disagrees with `parent_id` is rejected.
- A dot-form id without `parent_id` is created under the parent its name
  indicates, and rejected when that parent does not exist.

Each task can have:
- **Assignee** — team member key (matches `[assignees.<key>]` in config.toml)
- **Priority** — `low` / `medium` / `high`
- **Labels** — free-form tags
- **Done criteria** — checklist items (all must be checked before `done` transition)
- **Links** — URLs to issues, MRs, or docs
- **Notes** — markdown description
- **Schedule** — `start_date`, `due_date`, `estimate_hours`, `actual_hours`, `remaining_hours`, `milestone`, `pinned`
- **Dependencies** — task IDs this task depends on (circular deps rejected)

### Session Context

When saving context, the agent can record:

- **Summary** — one-line description of what happened
- **Decisions** — what was decided and why, with confidence levels (`confirmed` / `estimated` / `unverified`)
- **Blockers** — what's preventing progress
- **Checklist** — items for the next session
- **Handoff notes** — categorized as `caution`, `context`, or `suggestion`
- **References** — links to files, issues, MRs, wiki pages, or URLs
- **Context pointers** — specific files and line ranges the next session should look at
- **Git state** — current branch, recent commits, and dirty files (captured automatically)

`handoff_load_context` also returns project health diagnostics:

- **`docs_health`** — document count and warnings (e.g. documents without layer or verification matrix)
- **`trace_health`** — V-model traceability status and warnings
- **`requirements_health`** — requirement totals by status (`not_started`/`in_progress`/`implemented`/`tested`), with coverage warnings

These fields let the agent detect potential issues at session start without requiring a separate audit call.

#### Which tasks `handoff_load_context` lists

`task_tree` is **compact by default**: it holds the tasks that belong to the
session, not every task of the project (a project with 300 todos would
otherwise put tens of kilobytes of todos into every session start). Each listed
task carries a `scope_reason`:

| `scope_reason` | Tasks |
|---|---|
| `active` | `in_progress` / `blocked` / `review` (always all of them) |
| `scope` | The subtrees named in the `task_scope` argument (always all of them) |
| `previous_session` | Unfinished tasks in the previous session's `related_task_ids` (at most 20) |
| `sibling` | Unfinished siblings of those (at most 10 per parent, by `order`) |
| `unblocked` | `todo` tasks whose dependencies are all done (at most 10) |
| `branch` | Tasks named by the branch name or the latest 5 commit subjects (`fix/t431-x`, `t419-t424`) |
| `milestone` | `todo` tasks of the current milestone (the `active` milestone with the lowest `order`, else the one the `in_progress` tasks belong to) |
| `priority` | `todo` tasks without a milestone, by priority, then newest id |

Everything except `active` and `scope` shares one budget,
`[settings] compact_task_limit` (default 40). Ancestors of listed tasks are kept
so the tree stays connected (they have no `scope_reason`). `task_tree_meta`
reports what was left out (`omitted_total`, `omitted_by_status`,
`omitted_without_milestone`, `truncated`) and how to get it; `task_summary`
always counts every task. To fetch other tasks use `handoff_list_tasks`; to get
the complete tree exactly as before v0.47.3 pass `task_tree: "full"`
(`handoff-mcp session load --task-tree full`). `session_guidance.suggested_fields.related_task_ids`
lists only work in flight, the previous session's unfinished tasks and your
claimed tasks (at most 20).

### Dashboard

`handoff_dashboard` scans directories for projects with `.handoff/` and shows a summary:

```
## my-project (3 tasks)
  - [in_progress] Implement auth (high)
  - [todo] Add tests (medium)
  - [blocked] Deploy staging (medium)

## other-project (1 task)
  - [review] Update README (low)
```

## Configuration

`.handoff/config.toml`:

```toml
[project]
name = "my-project"
description = "Project description"

[settings]
# session_prune_limit = 100   # Opt-in: keep at most N closed sessions (default: keep all; heads are never pruned).
                              # The old `history_limit` is deprecated and ignored since v0.47.3.
done_task_limit = 10          # Max completed tasks to show
compact_task_limit = 40       # Tasks (besides active ones) in handoff_load_context's compact task_tree
auto_git_summary = true       # Kept for older projects; the server does not read it
require_estimate_hours = true # Require estimate_hours on leaf tasks (default true)
multi_session = true          # Allow multiple active sessions (default true for new projects)
ai_estimate_multiplier = 0.2  # Multiplier turning human estimates into AI-effort hours
# default_estimate_hours = 2.0  # auto_schedule's assumed hours for tasks without an estimate (default 8.0)
# schedule_stale_notice = false # Stop adding `schedule_stale: true` to update_task / doc_save responses (default true)
# layer_missing_notice = false  # Stop the DIAG-D001 warning for layer-less spec/design documents (default true)
timer_provider = "auto"       # "auto" | "mcp" | "off"; "vscode" needs an extension up to v0.18.5
timer_authority_ttl_secs = 30 # Heartbeat freshness TTL for authority.json
timer_idle_timeout_minutes = 10 # Idle pause threshold for editors; the server does not read it

[dashboard]
scan_dirs = ["~/pro/"]     # Directories to scan for dashboard

[calendar]
work_hours_per_day = 8
closed_weekdays = ["sat", "sun"]
closed_dates = ["2026-12-25"]
open_dates = []
schedule_mode = "auto"     # "auto" or "manual"
overwork_limit_percent = 150
work_start_hour = 8        # 0-23 (must be before work_end_hour)
work_end_hour = 20         # 1-24
max_parallel_tasks = 1     # >= 1

[calendar.day_hours]
fri = 4                    # Per-weekday hour overrides

[effort_budget]
total_hours = 500          # Total project effort cap

[assignees.alice]
display_name = "Alice Chen"
color = "#4A90D9"
work_hours_per_day = 8
closed_weekdays = [1, 2]   # Per-assignee overrides

[assignees.bob]
display_name = "Bob Martinez"
color = "#E74C3C"
work_hours_per_day = 6

[gantt_view]
sort = "start"             # start, id, id-desc, status
zoom = "week"              # day, week, month
mode = "compare"           # plan, actual, compare

[trace]
profile = "standard"
suspect_notice = "actionable" # actionable, all: which changed links are reported unasked
orphan_guard = "warn"      # off, warn, block: a task with no requirement link entering review/done
# See `handoff-trace` skill for layers/done_guard/id_prefixes/custom profiles.

[commands]                 # Project commands; any shell command line. All keys optional.
install = "npm install"
build = "npm run build"
test = "npm run test"
lint = "npm run lint"
format = "npm run format"
typecheck = "npm run typecheck"
smoke = "./scripts/smoke.sh"   # One command that shows the app still starts and works
audit = "npm audit"            # Dependency audit
# The tests of some targets only, for `handoff-mcp verify` (see Running checks). A list, run without a shell.
test_scoped = ["npm", "test", "--", "{targets}"]

# For linked git worktrees only (see Running checks)
# worktree_setup = "npm install"      # Prepares a worktree before its first check
# worktree_parallel = false           # Worktrees cannot be used at the same time

[commands.env]             # Variables for the commands `handoff-mcp verify` runs
CI = "1"

[commands.verification]    # Who verifies the work in /session-loop (see Running checks)
# mode = "batched"          # per_developer (default) or batched
# red = "bugfix_only"       # always or bugfix_only; default: always, with batched bugfix_only

# [commands.worktree_env]             # More variables, in a linked worktree only
# CARGO_TARGET_DIR = "{slot_dir}/target"

[release]                  # Pre-release check (see Release check)
manual_checks = ["docs_updated", "store_listing"]   # Items a person confirms: manual:<name>

[session_loop]             # See Roadmap settings
# profile = "standard"     # express, standard, full, elite
# decision_mode = "ask"    # board (default) or ask

[roadmap]
# auto_place = "auto"      # auto, suggest, off
# task_gate = "block"      # block, warn, off

[roadmap.defaults]         # Plan settings, unless a plan says otherwise
# found_bugs = "parallel"
# found_improvements = "ask"
# track_mode = "alternate"
# integration_branch = "develop"
# approval = "per_session"
```

`decision_mode` and `profile` belong in `[session_loop]`, not in `[roadmap.defaults]`;
`handoff_update_config` rejects them there, as it rejects unknown values. A bad value
written by hand leaves the config readable and is reported by `handoff_doctor`. A table
given to `handoff_update_config` for `session_loop`, `roadmap` or `roadmap.defaults`
is merged key by key.

`[commands]` is the source of truth for the project's commands; `handoff-mcp setup`
fills it from the project's manifests (see
[Project sections and commands](#project-sections-and-commands)). The MCP server
never runs these commands itself.

### Running checks

`handoff-mcp verify run <name>` runs a command of `[commands]`, prints the result as
JSON and records it. `handoff-mcp verify status` says whether that result still holds.
`handoff-mcp verify plan` says how the work of a session is to be verified, and `verify snapshot`
with `verify changes` what was changed after a certain moment. None of them has an MCP tool: the server never runs a command.

```bash
handoff-mcp verify run test                                    # the whole suite
handoff-mcp verify run test_scoped --target a.test --target b.test
handoff-mcp verify status test                                 # exit code 0: passed, and nothing changed since
handoff-mcp verify isolation                                   # can worktrees run at the same time?
handoff-mcp verify plan --task t1 --task t2                    # verification settings of a session
handoff-mcp verify snapshot --name before-fixes                # remember what the files hold now
handoff-mcp verify changes --since before-fixes                # what has changed since
```

- **`test_scoped`** is a list, the program first. `{targets}` stands for all targets, each
  an argument of its own; `{target}` runs the command once per target and may be part of a
  longer argument (`"--filter={target}"`). No shell is involved, and a target that starts
  with `-` is refused, because the program would take it as an option. On Windows name the
  file, such as `npm.cmd`.
  A placeholder in code for a shell or an interpreter (`sh -c`, `cmd /C`, `python -c`) is refused: pass the target as
  an argument, as in `["sh", "-c", "npm test -- \"$1\"", "sh", "{target}"]`.
- Without `test_scoped`, `test` runs instead; without `typecheck`, `lint`. The result says
  so in `substituted_for`.
- **`[commands.env]`** holds variables for these commands. Records keep their names, not
  their values; what a command prints itself is kept as it is. `setup --check --run` and `release-check --run` do not use them.
- `--timeout <seconds>` (default: `[onboarding] command_timeout_sec`, else 600) stops the
  command with everything it started. Outside Linux this can miss a process whose parent has
  ended, or one that starts at that very moment. Exit code: 0 passed, 1 failed, 2 could not run,
  3 timed out.
- A record is **stale** when a tracked or an untracked file changed (ignored files and
  `.handoff/` do not count; a commit alone changes nothing), when the command or a variable
  changed, or when files changed during the run. Without a git repository, or when the
  repository ignores the project, it is `unknown`.
- A file that is changed **and put back** during a run cannot be told from one that was
  only written again: the record then holds, with a warning.
- A failure of `test_scoped` counts until its targets are run again with the same command and files. A run that was
  interrupted counts as not passed.
- Both work on the **current directory**, not on `CLAUDE_PROJECT_DIR`, so that a worktree is
  checked itself; the commands do not get that variable either. Each worktree has records of its own. The last 200 are kept in
  `.handoff/verify/`, which belongs in `.handoff/.gitignore`.

#### What changed since a moment

`verify snapshot --name <name>` remembers a hash of every file that is tracked or untracked and
not ignored; `verify changes --since <name>` lists the files that hold something else now. In
between nothing has to be committed, so the changes of one person or agent can be told from those
that were there before, and compared with what was reported.

- The first snapshot of a name stays, so that it cannot be replaced after the fact. The 20 newest
  are kept in `.handoff/verify/`. A snapshot counts for the worktree it was taken in.
- `path` is relative to the top of the git working tree, `project_prefix` leads from there to the
  project. `at_start` says whether the checked out commit has the file.
- `during_runs_only` is true when nothing but commands of `verify run` changed the file, such as a
  formatter; `run_commands` names them. `run_origins` lists what the file held before the latest
  of these commands, to compare with a later moment than the snapshot; `restored` does so for a file
  that is as it was again. `redefined` names commands that ran under another definition than now. `runs` counts how often each command ran since.
- **What it cannot see**: an edit made before the snapshot, which part of a changed file somebody
  did not report, and an edit by hand while a command of `verify run` is running. Run the commands one at a time: two at once look like an edit by hand.

#### Who verifies the work of a session

`/session-loop` of the task loop plugin verifies in one of two modes. `per_developer`, the
default, has every developer check its own scope. With `batched` the developers write code and
tests side by side and run nothing; then one role formats, checks and tests all of it and fixes what
fails, until the whole suite passes. Findings of a review go to one role too, which fixes them and
checks again. What these roles changed is compared with what they reported. The mode is meant for projects whose checks are slow. In the one
comparison made (one sample project, 4 developers, 3 sessions each) it took about as long as `per_developer`
(13.8 and 14.3 minutes), ran the checks for less than half the time in total, and cost about a quarter
more; neither missed a defect of the sample. It needs `[commands] test` and a git repository that lists the
files of the project. `express`, `elite`, a single
developer, developers in worktrees and a CLI without `verify plan` run `per_developer`, and the
result says why.

```toml
[commands.verification]
mode = "batched"          # or `verify_mode: batched` for one run of /session-loop
# red = "always"          # Tasks whose test must be seen to fail first; batched: only bugs
```

`handoff-mcp verify plan [--mode <m>] [--red <r>] [--task <id>]...` resolves
these settings (option, else configuration, else default) and prints them with their source,
which of `format`, `typecheck`, `lint`, `test_scoped` and `test` are defined with an identifier of
each definition, a `run_id` for the snapshot of the session, whether `snapshots` can be taken, and for each task
whether it has the label `bug` and which tests are affected. Affected tests are the `test_refs`
of the requirement items whose `impl_refs` lie in the task's `scope_paths` (or contain them), and
of the items that verify those; at most 50 are listed. It runs and writes nothing, and exits
with 2 on a wrong value or an unknown task.

#### How long the checks of a session take

```bash
handoff-mcp verify session start --name <run_id>                          # the `run_id` of `verify plan`
handoff-mcp verify session end --name <run_id> --mode batched --rework 2  # what ran since, how long
handoff-mcp verify session decline                                        # do not suggest the other mode again
```

`/session-loop` calls these. `end` adds up the runs of `verify run` since the start: how many of each
command and how long, `check_ms` (the time in which at least one was running, an overlap counted
once) and `elapsed_ms` (from the start to the end of the last one). What is not known is `null` or
counted as `unknown`, not 0, and `problems` says why a session is not `usable`: a run that did not
finish, records that were dropped, a clock that was set back, runs in another directory or worktree, a command that was
defined anew, another session at the same time, or what `--not-comparable` gave as the reason.

When a check was running for more than half of the time in the newest three sessions of the
mode in use, with the commands as they are now, `verify plan` adds a `suggestion` with the other mode,
the numbers and what is known of the difference. It changes nothing: set `mode` yourself, or decline.
A declined suggestion stays away until the mode, `red` or a command changes. The sessions are kept in
`.handoff/verify/`, for this machine only.

#### Linked git worktrees

Worktrees that are used at the same time get in each other's way when they build into one
directory, or when their dependencies are those of the primary tree. Three settings keep them
apart; `verify run` uses the first two in a linked worktree only, never in the primary tree.

```toml
[commands]
test = "\"$VENV/bin/python\" -m pytest"
worktree_setup = "python3 -m venv \"$VENV\" && \"$VENV/bin/pip\" install -e ."

[commands.env]
VENV = ".venv"                  # the primary tree's own environment

[commands.worktree_env]
VENV = "{slot_dir}/venv"
CARGO_TARGET_DIR = "{slot_dir}/target"
```

- **A variable your commands need must exist in the primary tree too**, through
  `[commands.env]`: the primary tree never gets `worktree_env`, and the full run after a merge
  happens there.
- **`[commands.worktree_env]`** holds more variables; one that `[commands.env]` sets too wins
  over it. `{slot}` is the number of the worktree (from 1), `{slot_dir}` a directory
  handoff-mcp makes for that number, and `{worktree}` the top of the worktree. No other `{`
  or `}` can be written.
- A worktree gets the smallest free number on its first run and keeps it; the number of a
  worktree that is gone is used again, with its directory emptied first.
- The directories lie in your cache directory, under `handoff-mcp/verify/`
  (`$XDG_CACHE_HOME` or `~/.cache`; `~/Library/Caches` on macOS; `%LOCALAPPDATA%` on
  Windows). Put output in a **subdirectory** of `{slot_dir}`, as above: handoff-mcp only
  empties or removes a directory that holds its marker file, so a command that replaces
  `{slot_dir}` itself makes the next run fail.
- **`worktree_setup`** is a command (a string) that runs before the first check in a worktree,
  and again when it or one of the variables changed, or when the slot directory is new.
  Changed files alone do not repeat it. Until it passes, nothing else starts
  (`status: "error"`, exit code 2). Its time, also a wait for another run that is preparing the
  worktree, counts towards `--timeout`. `verify run worktree_setup` runs it on purpose.
- `handoff_worktree_merge` frees the number and removes the directory together with the
  worktree. It looks in the cache directory of its own environment, so `XDG_CACHE_HOME` has to
  be the same there. Places you name yourself in `worktree_env` are never removed.

`handoff-mcp verify isolation` says, without running or writing anything, whether two
worktrees would write their output to the same place:

| `verdict` | Meaning | Exit code |
|---|---|---|
| `shared` | `worktree_parallel = false`; a variable of `worktree_env` (or `CARGO_TARGET_DIR` / `CARGO_BUILD_TARGET_DIR` from anywhere) leads both to one path; or a Cargo configuration file sets such a `build.target-dir` | 1 |
| `separate` | None of that, and `worktree_env` has an absolute path of its own for each slot | 0 |
| `unverified` | Neither can be said | 0 |

`reasons` names the source and the shared path. Sharing by other tools, and Cargo's
`build.build-dir` and `include`, are not looked at.

All configuration sections can be updated via `handoff_update_config` with dot-notation keys (e.g., `"calendar.work_hours_per_day": 7`).

### Next step

`handoff_next_step()` (MCP) and `handoff-mcp next-step` (terminal) answer "what
should happen next in this project?" with the project's state and **one**
recommended operation: `{state, action: {title, command, reason}, facts}`.

The states are checked in this order, and the first that applies is returned:

| # | State | Applies when | Recommended operation |
|---|-------|--------------|-----------------------|
| 1 | `not_initialized` | the project has no `.handoff/` | `handoff_init` |
| 2 | `not_ready` | the [readiness check](#readiness-check) (without results) is not ready | what its first failed check says to do |
| 3 | `review_pending` | a task is in `review` | confirm that task (`handoff_get_task`) |
| 4 | `in_progress` | a task is `in_progress`, or a session is active | resume it |
| 5 | `no_brainstorm` | no finalized brainstorm report and no requirement item | `/brainstorm-loop` |
| 6 | `no_requirements` | the requirement layer has no item, or only those of a plan made from a brainstorm and no task exists | `/requirement-loop` (with the first plan item) |
| 7 | `no_tasks` | requirement items exist, but the project has no task | with an active plan `handoff_roadmap(action: "next")`, else `handoff_trace_tasks(mode: "propose", select: {layers: ["requirement"]})`, which gathers what you need to write the tasks |
| 8 | `ready_tasks` | a `todo` task whose dependencies are all done or skipped | `/session-loop` |
| 9 | `plan_unfinished` | no task can be started, and an active plan has unfinished items | `handoff_roadmap(action: "next")` |
| 10 | `release_ready` | no unfinished task, and a milestone that is neither released nor cancelled | `handoff_release_check` (see [Release check](#release-check)) |
| 11 | `all_done` | none of the above | plan what comes next (`/brainstorm-loop`); when unfinished tasks remain that cannot start, clear what blocks them |

- `action.command` is a slash command, a tool call or a sentence to act on.
- `facts` holds the counts the decision looked at (`doctor`, `tasks`,
  `active_sessions`, `brainstorm_reports`, `requirement_items`, `milestones`). A
  group the decision did not need is left out.
- The tool is read-only: it writes nothing, runs no command and starts no
  process. It works on a project that is not initialized yet.
- With `[onboarding] next_step = true`, `handoff_load_context` carries the same
  answer as its `next_step` key. Without the setting the key is absent and the
  response is unchanged.
- `handoff_trace_next` is a different tool: it lists the verification items of
  the trace graph that still need attention.

### Readiness check

`handoff_doctor` (MCP) and `handoff-mcp setup --check` (terminal) give the same
diagnosis of whether the project is ready for the task loop:

| Check | Passes when |
|-------|-------------|
| `handoff_initialized` | `.handoff/config.toml` exists and can be read |
| `mcp_registered` | a handoff server entry is found in `.mcp.json`, `~/.claude/settings.json`, `~/.claude.json`, the Claude Code plugin list or `~/.codex/config.toml` (`skip` when none is found: other clients are not inspected) |
| `claude_md_sections` | `CLAUDE.md` has the four [project sections](#project-sections-and-commands) |
| `claude_md_todo` | no `TODO(handoff)` marker is left in `CLAUDE.md` |
| `commands_defined` | `[commands]` defines at least one command |
| `cmd_install` / `cmd_build` / `cmd_test` / `cmd_lint` / `cmd_typecheck` | that command ran with exit code 0 |
| `smoke_defined` | `[commands] smoke` is defined (`skip`, never a failure, when it is not) |
| `secrets_untracked` | Git tracks no file whose name matches a secrets pattern (`skip` outside a Git repository). See [Secrets files and the dependency audit](#secrets-files-and-the-dependency-audit) |
| `dependencies_audited` | `[commands] audit` ran with exit code 0 (`skip` when it is not defined or no result was given) |

Each check is `pass`, `fail` or `skip` (`manual`, a person has to confirm, is
part of the same vocabulary for the release check). `skip` means the check was
not carried out and is never counted as a pass. Every `fail` comes with a
`next_step`. The project is **ready** when nothing failed.

Commands are only run when you ask for it, and never by the MCP server:

- **`handoff_doctor()`** returns the defined commands in `commands_to_run`
  (`{id, command, timeout_sec}`) and marks their checks `skip`. The agent runs
  them and calls again with
  `results: [{id, command, exit_code?, duration_ms?, output_tail?, error?}]`;
  the tool judges those (`source: "reported"`). A result for a command that is
  not the current `[commands]` value is not used and fails the check. A call
  with an argument or result field the tool does not know, or with an empty
  `error`, is rejected instead of being judged.
- **`handoff-mcp setup --check --run`** runs the commands itself, in the project
  directory, through the shell (`sh -c`; `cmd /C` on Windows), and judges the
  results (`source: "executed"`). A command that cannot be found, or that runs
  longer than `[onboarding] command_timeout_sec` (default 600), fails. It runs
  `install`, `build`, `test`, `lint`, `typecheck` and `audit`; `format` and
  `smoke` are not run.
- Once commands were run, a project without `[commands] test` is not ready.

`handoff-mcp setup --check` prints the hook status followed by the diagnosis;
add `--json` to print only the JSON that `handoff_doctor` returns. The exit code
is 0 when the project is ready and 1 when it is not.

#### Secrets files and the dependency audit

Two checks are shared by the readiness check and the
[release check](#release-check):

- **`secrets_untracked`** fails when Git tracks a file whose name matches one
  of `.env`, `.env.*`, `*.pem`, `*.key`, `id_rsa`, `id_ed25519`,
  `credentials.json` or `secrets.*`, in any directory. `.env.example`,
  `.env.sample` and `.env.template` are never reported. The `detail` lists the
  matching paths.
  - Only **file names** are matched. File contents are not scanned, so a `pass`
    does not mean the repository holds no secret.
  - The list of tracked files is read from the Git index file; `git` is not
    started. Outside a Git repository, or when the index cannot be read
    completely (a split or sparse index), the check is `skip`.
  - A project in a subdirectory of a larger repository is checked for its own
    files.
  - Replace the patterns with `[onboarding] secret_file_patterns = ["*.tfstate", ...]`.
    `*` matches any run of characters and `?` one; letter case is ignored. A
    pattern without `/` applies to the file name in every directory, one with
    `/` to the whole path. An empty list switches the check to `skip`.
- **`dependencies_audited`** judges the result of `[commands] audit` (for
  example `npm audit` or `cargo audit`), handed out in `commands_to_run` and
  judged like the other commands. Its `detail` quotes the end of the command's
  output (up to 20 lines). It is `skip` when the command is not defined or no
  result was given, never a pass.

### Release check

`handoff_release_check(milestone)` (MCP) and
`handoff-mcp release-check <milestone>` (terminal) answer one question before a
milestone ships: is everything it promised done, verified and safe to release?

| Item | Passes when |
|------|-------------|
| `tasks_done` | every leaf task of the milestone is `done` or `skipped` (`refs` lists the others). A subtask without a milestone of its own belongs to its parent's |
| `no_open_bugs` | no task of the milestone labelled `bug` is still open |
| `requirements_verified` | every requirement-layer item planned for the milestone is `passing`, and none of those passes rests on an outdated result (`refs` lists the others; `skip` when the milestone has no requirement). Items only a plan document defines are not requirements. An outdated result is one `handoff_trace_suspect` lists in `reverify` that no later pass has answered: verify again and record it, or clear the mark when the change has no effect. For a changed referenced file, set `impl_refs`/`test_refs` again |
| `plan_items_ready` | no open plan item of the milestone lacks tasks (`refs` lists those that do, see `unlinked_items` in [Roadmap](#roadmap)) |
| `tests_pass` / `smoke_pass` | `[commands] test` / `smoke` ran with exit code 0 |
| `secrets_untracked` / `dependencies_audited` | see [Secrets files and the dependency audit](#secrets-files-and-the-dependency-audit) |
| `manual:<name>` | a person confirmed it; one item per entry of `[release] manual_checks` (`manual` until then) |

The answer is `{milestone, ok, items: [{id, status, detail, refs?, source?,
checked_at?}], commands_to_run}`. While provisional decisions of the
[review board](#user-review-board) are unanswered, it also holds
`pending_decisions: [{id, title, task_id}]` and `warnings`; they do not change
`ok`. **`ok` is true only when every item is
`pass`**: an item that was skipped (not carried out) or still waits for a person
keeps it false, so a project without a smoke command, an audit command or
requirements for the milestone does not get `ok: true`.

As with the readiness check, the MCP tool never runs a command:

1. `handoff_release_check(milestone: "v1.0")` reports the command items as
   `skip` and lists the defined commands in `commands_to_run`.
2. The agent runs them and calls again with `results` (the same shape as for
   `handoff_doctor`, with the ids `tests_pass`, `smoke_pass`,
   `dependencies_audited`).
3. When a person has confirmed a manual item, pass
   `confirm: ["manual:docs_updated"]`. It stays confirmed for that milestone.

Results and confirmations passed in are recorded in
`.handoff/release/<milestone>.json` (per command: status, exit code, who ran it,
when). A call with neither writes nothing. A call without `results` never falls
back on a recorded result: those items are `skip` again, so an old run cannot
make today's check pass. An unknown milestone is an error.

In a terminal:

```bash
handoff-mcp release-check v1.0                                 # print the check as JSON
handoff-mcp release-check v1.0 --run                           # also run test / smoke / audit and judge them
handoff-mcp release-check v1.0 --confirm manual:docs_updated   # record a confirmation
```

The exit code is 0 when the check is `ok`, 1 when it is not, and 2 when it could
not be carried out (a usage error, an unknown milestone).

#### Release guard

`[onboarding] release_guard` puts the release check in front of the moment a
milestone becomes `released`
(`handoff_update_milestone(name, status: "released")`,
`handoff-mcp milestone update --name <name> --status released`):

| `release_guard` | When an item of the check is not `pass` |
|-----------------|------------------------------------------|
| `off` (default) | Nothing is checked. The reply is the same as without the setting |
| `warn` | The milestone is released, and the reply lists the items: one `Warning: release check: <id> [<status>] <detail>` line each |
| `block` | The call is rejected with the same list and nothing changes. `force: true` releases anyway, with the items as warnings |

Releasing a milestone never runs a command. The items that follow from the
project's data (`tasks_done`, `no_open_bugs`, `requirements_verified`, `plan_items_ready`,
`secrets_untracked`, `manual:<name>`) are judged on the spot. The command items
(`tests_pass`, `smoke_pass`, `dependencies_audited`) are read from the last
result recorded in `.handoff/release/<milestone>.json`; without a record, or
when `[commands]` has changed since, the item counts as not verified (`skip`).
Because a record may be out of date, the warnings and the error say when each
recorded result was judged. Run the release check and report fresh results
before releasing.

When every item passes, the reply carries no release warning. Only the move to
`released` is guarded: other status changes, and edits to a milestone that is
already released, are not.

### Beginner preset and `[onboarding]`

The `[onboarding]` section switches on guidance and checks aimed at first-time
users. Every key is off by default, and a `config.toml` without the section is
read as all-off and is never rewritten because of it, so existing projects
behave exactly as before.

```toml
[onboarding]
preset = "beginner"        # Name of the preset that was applied
preflight = "run"          # "off" (default) | "check" | "run": readiness check before a session is planned
next_step = true           # handoff_load_context carries the answer of handoff_next_step as `next_step` (default false; see Next step)
smoke_check = true         # Run [commands] smoke before implementation starts (default false)
release_guard = "warn"     # "off" (default) | "warn" | "block": consult the release check when a milestone is released (see Release guard)
security_min_nfr = true    # Require a decision on the minimum security requirements (default false)
command_timeout_sec = 600  # Seconds a [commands] command may run in the readiness and release checks (default 600)
smoke_timeout_sec = 120    # Seconds the smoke command may run in the smoke check of /session-loop (default 120)
secret_file_patterns = [".env", "*.pem"]   # Replaces the default secrets patterns (see Readiness check)
```

handoff-mcp stores and validates these values; the task-loop commands read them
to decide which checks to run (`next_step` and `release_guard` are applied by
handoff-mcp itself).

`preflight` and `smoke_check` act at the start of `/session-loop`, before a task
is fetched. With `preflight = "check"` the session manager calls
`handoff_doctor()`; with `"run"` it also runs the commands the tool hands out
(the dependency audit included) and reports the results. A project that is not
ready ends the session there: the failed checks are shown with their
`next_step`, and no Workflow is launched. With `smoke_check = true` the manager
runs `[commands] smoke`; when it fails, the session ends, one task labelled `bug`
and titled `[smoke] Smoke check failed` is filed (launching again does not file
a second one) and `/bugfix-loop task: <id>` is proposed. Without a smoke command
the check is recorded as `skip`.

`security_min_nfr` acts in `/requirement-loop`: before the NFR gate of Phase 2 the
user decides, for each of three items (handling of secrets, validation of
external input, dependency updates), whether it becomes an `NFR-` requirement or
is out of scope, with a reason. The decisions are kept in the NFR document, and
an undecided item keeps the gate closed.

The **`beginner` preset** sets everything for one person building a first
application, in one step:

| Key | Value |
|-----|-------|
| `trace.profile` | `minimal` |
| `trace.done_guard` | `warn` |
| `session_loop.profile` | `standard` |
| `onboarding.*` | the values shown above |

- **New project**: `handoff_init(project_name: "...", preset: "beginner")`, or
  `handoff-mcp init --project-name <name> --preset beginner`. Without `preset`
  the new `config.toml` is the same as it has always been.
- **Existing project**: `handoff_update_config(preset: "beginner")`, or
  `handoff-mcp config update --preset beginner`. The reply is JSON
  `{preset, applied, changes: [{key, old, new}], overwrites: [key], message}`.
  Keys without a value are set immediately. If the preset would replace a value
  the project already set, nothing is written and `overwrites` names those
  keys; repeat the call with `confirm: true` (`--confirm`) to apply it.
- An unknown preset name is an error that lists the accepted names and changes
  nothing. `preset` and `updates` cannot be combined in one call.

### Estimates and AI effort

handoff-mcp distinguishes the **raw human-effort estimate** you record on a task
from the **AI-effort hours** used in scheduling and metrics:

- **`require_estimate_hours`** (default `true`) — `handoff_update_task` rejects
  creating or updating a *leaf* task in `in_progress` / `review` / `done` without
  `schedule.estimate_hours > 0`. Parent tasks (with children) and tasks in `todo` /
  `blocked` / `skipped` are exempt, and an estimate already on the task satisfies
  the requirement. Set to `false` to opt out.
- **`ai_estimate_multiplier`** (default `0.2`) — the factor applied to raw
  estimates to model how long the work takes when an AI agent does it. Always
  record the *raw human-effort* estimate; the multiplier is applied at
  aggregation time by `handoff_get_metrics` (`total_adjusted_estimate_hours` and
  per-milestone `adjusted_estimate_hours`) and `handoff_get_capacity`. Raw values
  are never overwritten.
- **`default_estimate_hours`** (optional, default `8.0`, must be `> 0`) — the hours
  `handoff_auto_schedule` assumes for a task with no `estimate_hours`. When any task
  falls back to it, the response `warnings` says how many and which value was used.

### Warning noise

- **`schedule_stale_notice`** (default `true`) — when a `handoff_update_task`
  call changes a task's status, dependencies or schedule, the response ends with
  `schedule_stale: true` (and `handoff_doc_save` returns `schedule_stale: true`
  when the document's `task_ids` change) to suggest re-running
  `handoff_auto_schedule`. Set `false` in projects that do not use
  auto-scheduling and the signal is never added (`handoff_auto_schedule` itself
  still reports `schedule_stale: false`).
- **`layer_missing_notice`** (default `true`) — `handoff_doc_save` warns with
  `DIAG-D001` when a `spec`/`design` document is saved without a V-model
  `layer`. Set `false` to stop that warning for projects that keep plain
  documents on purpose; other warnings are unaffected.
- A dependency on a task ID that does not exist yet is accepted with a
  `DANGLING_DEPENDENCY` warning, which also notes that the dependency may become
  circular if that ID is later assigned to a different task.
- A task milestone (`schedule.milestone`) that has no `[milestones.<name>]`
  definition in `config.toml` is accepted with an `UNKNOWN_MILESTONE` warning.
  Check the spelling, or define the milestone with `handoff_add_milestone`.
- Replacing the title, the notes, or a non-empty `done_criteria`, `labels`,
  `links`, `scope_paths` or `dependencies` list of a task that is `done` or in
  `review` is accepted with a `DONE_TASK_OVERWRITE` warning naming the task and
  the field. For `labels` only a removed label counts; adding some is silent.
  `notes_append` adds to the notes without warning, and `force: true`
  suppresses the warning when the overwrite is intended.
- In a project with at least one V-model layer document other than a plan,
  creating a task without `requirement_ids` is accepted, and `handoff_update_task` ends its
  response with two information lines: `Info [REQUIREMENT_LINK_MISSING]` (link
  the task to a requirement, or add the missing requirement) and
  `Info [TRACE_PROPOSE]` (`handoff_trace_propose(task_id)` lists candidates).
  They are not added when an existing task is updated, or when the new task
  carries `requirement_ids` or the label `no-trace`. `handoff_import_context`
  reports the imported tasks without a link in one such line.

Both keys are set with `handoff_update_config` (for example
`settings.schedule_stale_notice`) and must be booleans.

## Project Memory

Sessions answer *"what was I doing last time?"*. **Memory** answers a longer-lived
question: *"what should every session in this project always know?"* — durable
lessons, rules, conventions, and gotchas that outlive any one session.

> **Note:** The memory tools (`handoff_memory_save`, `handoff_memory_query`, etc.) can always be
> called directly by the agent. For **automatic** injection — where relevant
> memories are surfaced on every prompt without the agent asking — you need to
> configure Claude Code hooks. See [Automatic injection via hooks](#automatic-injection-via-hooks).

Memories live in `.handoff/memory/` (one JSON file per memory, plus per-session
`injected/` sidecars). A built-in multilingual similarity engine (Japanese /
English, dictionary-free) ranks relevance and detects duplicates, all in-memory
and sub-millisecond.

### Using it directly

The agent can call the memory tools at any time:

- `handoff_memory_save` — record a memory. An exact duplicate is reported (not
  rewritten); a near-duplicate comes back as a `conflict` with both bodies so the
  agent can merge them (`merge_into=<id>`, `absorb_ids=[…]`) or save separately
  with `force=true`. **handoff-mcp never merges for you** — it surfaces both
  bodies and lets the agent decide.
- `handoff_memory_query` — fetch the memories most relevant to some text and/or files.
- `handoff_memory_delete` / `handoff_memory_cleanup` — delete a memory you have
  confirmed is wrong or obsolete; list near-duplicate clusters and old memories to
  review. Reading memories (`handoff_memory_query`, `handoff_memory_cleanup`) never
  changes a memory file, so it never produces a Git diff: only `memory_save`,
  a `merge_into` save and `memory_delete` do.

### Automatic injection via hooks

MCP is request/response — the server cannot push a memory into the agent's
context on its own. **Claude Code hooks** close that gap: they fire regardless of
what the agent intends, call `handoff_memory_query`, and inject the matching memories as
`additionalContext`. A per-session diff (keyed on the hook `session_id`) ensures
the same memory is **not injected twice in one session** — and an *edited* memory
(new content hash) is re-injected.

The hooks of the plugin `handoff-mcp-hooks` also call `handoff_doc_query` (those that
`handoff-mcp setup` installs do not), so relevant documents (saved via
`handoff_doc_save`) are staged into context alongside memories — outline first,
then full text as relevance/budget allows.

| Event | Calls | Effect |
|-------|-------|--------|
| `UserPromptSubmit` | `handoff_memory_query` (prompt text), `handoff_doc_query` (prompt text) | Inject memories and documents relevant to the prompt |
| `PreToolUse` (`Edit\|Write\|MultiEdit`) | `handoff_memory_query` (file path), `handoff_doc_query` (file path) | Inject memories and documents scoped to the file being edited |

The document search index is kept in `.handoff/docs/index_cache/`, so the
expensive analysis is done only for sections that changed. It is a cache: ignore
it in Git and delete it whenever you like. While it is being built (the first
query in a project with many documents) the server waits at most 2 seconds,
answers from the sections that are ready and reports the number of incomplete
documents as `index_pending`. A query that takes more than 4 seconds for any
reason is answered with no documents and `timed_out: true`, and completes the
index in the background.

`handoff_memory_cleanup` (review candidates, gc old sidecars) is not wired
to a hook by default — call it manually or from a CLI/cron job when you want
housekeeping. A `SessionStart` cleanup hook is safe: with the default
`apply_exact_merges=false` it deletes and rewrites no memory.

Memory files from v0.47.2 and earlier carry `hit_count` / `last_referenced_at`
usage counters that are no longer written or read. They load fine and are
dropped the next time that memory is saved. To remove them from every file in one
step, run `handoff-mcp memory strip-usage-stats` (dry-run, prints counts only) and
then `handoff-mcp memory strip-usage-stats --apply`. It changes only those two
keys and leaves `updated_at` as it is; it is never run automatically.

> The bundled `plugin-hooks/hooks/hooks.json` (used by the "Handoff MCP — Memory
> & Document Hooks" plugin) already wires both `handoff_memory_query` and
> `handoff_doc_query` on `UserPromptSubmit` and `PreToolUse`; the JSON examples
> below show the equivalent hand-written config for non-plugin setups.

> **Wire hooks in your *user/global* settings, not in the repo.** Hooks are a
> personal workflow choice; the handoff-mcp repo does not ship a `.claude/`
> hooks config, and you should not commit one into a shared project. Put the
> config in `~/.claude/settings.json` (global) or your own
> `.claude/settings.local.json` (git-ignored).

**Native `mcp_tool` hook (preferred).** Recent Claude Code versions can call an
MCP tool from a hook directly, with no wrapper script. In
`~/.claude/settings.json`:

```json
{
  "hooks": {
    "UserPromptSubmit": [
      { "hooks": [ {
        "type": "mcp_tool", "server": "handoff", "tool": "handoff_memory_query",
        "input": { "project_dir": "${cwd}",
                   "session_id": "${session_id}", "text": "${prompt}" }
      } ] }
    ],
    "PreToolUse": [
      { "matcher": "Edit|Write|MultiEdit", "hooks": [ {
        "type": "mcp_tool", "server": "handoff", "tool": "handoff_memory_query",
        "input": { "project_dir": "${cwd}",
                   "session_id": "${session_id}", "tool_name": "${tool_name}",
                   "text": "${tool_input.file_path}",
                   "file_paths": ["${tool_input.file_path}"] }
      } ] }
    ]
  }
}
```

(`server` must match the name you registered handoff-mcp under — `handoff` in the
[Setup](#setup-non-plugin) examples.)

**Wrapper script fallback.** If your Claude Code version doesn't support the
`mcp_tool` hook type, use the bundled `command` wrapper
[`scripts/handoff-memory-hook.py`](scripts/handoff-memory-hook.py). It reads the
hook JSON on stdin, calls the server over JSON-RPC, and emits
`additionalContext` — the memory tools return their payload as a JSON *string* so
both paths parse it identically. Point all three hooks at it:

```json
{
  "hooks": {
    "UserPromptSubmit": [
      { "hooks": [ { "type": "command",
        "command": "/path/to/handoff-mcp/scripts/handoff-memory-hook.py" } ] }
    ],
    "PreToolUse": [
      { "matcher": "Edit|Write|MultiEdit", "hooks": [ { "type": "command",
        "command": "/path/to/handoff-mcp/scripts/handoff-memory-hook.py" } ] }
    ]
  }
}
```

The script resolves the `handoff-mcp` binary from `PATH` (override with
`HANDOFF_MCP_BIN`) and **fails safe**: on any error it prints nothing and exits
0, so a memory miss is silent and never blocks your prompt.

### Upgrading from a version with a `SessionStart` cleanup hook

Versions before this fix had `handoff-mcp setup` (and the
`handoff-mcp-hooks` plugin) install a **synchronous `SessionStart` hook**
that ran `handoff_memory_cleanup` on every session start. Under many
parallel sub-agents (e.g. `/research-loop`), that hook could pile up heavy
cleanup calls on the single-threaded server and hang your editor.

The `SessionStart` cleanup hook has been removed entirely — `memory_cleanup`
is still available, but only via manual/CLI invocation, never auto-fired.
If you already ran `handoff-mcp setup` before this change, migrate with
**one** of the following:

- **Re-run setup** (recommended): `handoff-mcp setup`. It now detects and
  automatically strips the legacy `SessionStart` cleanup hook while leaving
  your other handoff hooks untouched. Use `handoff-mcp setup --check` first
  if you want to confirm whether the legacy hook is present before touching
  anything.
- **Manual edit**: open `~/.claude/settings.json` and delete the
  `hooks.SessionStart` entry whose `tool` is `handoff_memory_cleanup` (remove
  the whole `SessionStart` key if that was its only entry).
- **Plugin users**: `/plugin update handoff-mcp-hooks@handoff-mcp-marketplace`
  to pick up the new `hooks.json`, then restart Claude Code. This one ships
  inside the plugin, so no binary update is needed.

Restart Claude Code after any of the above for the change to take effect.

### Optional workflow observer (Claude Code)

For workflow performance investigations, `scripts/claude-workflow-observer.js`
normalizes Claude Code lifecycle hooks into an append-only JSONL file. It is
**not enabled by this repository or by plugin frontmatter**: copy the command
paths from [`plugin-hooks/observer/hooks.json`](plugin-hooks/observer/hooks.json)
into your own `~/.claude/settings.json` or managed settings, replacing both
`/ABSOLUTE/PATH/TO/...` placeholders. Keep the log outside the repository, for
example `~/.local/state/handoff-mcp/claude-workflow.jsonl`.

The observer records `agent_started`, `phase_changed`, `tool_started`,
`tool_finished`, and `agent_finished`. It uses `session_id` as the fallback
agent/run correlation key and preserves a supplied `agent_id`, parent session,
task, phase, and `tool_use_id` where the hook runtime supplies them. It does
not record prompt text, tool input, command arguments, or command output; Bash
events retain only the executable name to support duration aggregates.

Set these environment variables in the hook command only when the workflow
wrapper can supply stable values:

| Variable | Purpose |
|-------|---------|
| `HANDOFF_OBSERVER_LOG` | Absolute JSONL destination; if omitted, no event is written. |
| `HANDOFF_WORKFLOW_RUN_ID` | Parent workflow-run correlation ID. |
| `HANDOFF_WORKFLOW_TASK_ID` | Handoff task identifier. |
| `HANDOFF_WORKFLOW_PHASE` | Workflow phase (for example `implement`). |

The hook always exits successfully, including a malformed event or unwritable
log, and it does not print hook output. This makes it observational only; it
cannot enforce command policy. Aggregate a completed or still-running run with:

```bash
node /ABSOLUTE/PATH/TO/claude-workflow-observer.js summarize \
  ~/.local/state/handoff-mcp/claude-workflow.jsonl
```

The summary reports `status: "running"` until an explicit `SessionEnd` or
`SubagentStop` arrives, even if a native journal contains only a started/result
pair. It also reports turn/tool counts, tool wait, estimated model wait,
per-executable duration, and the longest command. Estimated model wait is wall
time not covered by paired hook-visible tools, so it includes streaming and any
other uninstrumented interval; it is not a token-level OTel replacement.

Claude Code's OpenTelemetry export remains complementary: it can provide
process-level traces, but the command hook is the source for this normalized
per-agent lifecycle stream. The hook input varies by Claude Code version:
`session_id` and `tool_use_id` are usable fallback correlation keys, while an
independent workflow run, task, and phase must be supplied by the wrapper.

### Memory settings

All under `[settings]` in `.handoff/config.toml`, all with safe defaults
(existing projects need no change), all settable via `handoff_update_config`:

| Key | Default | Meaning |
|-----|---------|---------|
| `memory_enabled` | `true` | Master switch. When `false`, all four memory tools return a benign empty result and write nothing |
| `memory_dup_threshold` | `0.72` | Jaccard similarity at/above which a save is a near-duplicate conflict and cleanup groups a cluster |
| `memory_query_min_score` | `2.0` | BM25 relevance floor for `handoff_memory_query` results |
| `memory_query_limit` | `5` | Max memories returned per query |
| `memory_stale_days` | `60` | Days since a memory's `updated_at` before `handoff_memory_cleanup` lists it as a review candidate (an age signal only; nothing is deleted) |
| `memory_injected_gc_days` | `14` | Age at which per-session injection sidecars are garbage-collected; `0` = never delete them |

## CLI API

Most MCP tools can also be called from the shell:

```bash
handoff-mcp <group> <action> [--key value ...]
```

All output is JSON on stdout, suitable for scripting and programmatic use
(e.g. `child_process.execFile` from a VSCode extension).

**Examples:**

```bash
# Memory operations
handoff-mcp memory save --text "Always use atomic_write" --kind lesson --tags safety,io
handoff-mcp memory query --text "atomic" --limit 5
handoff-mcp memory delete --id m-20260630-...

# Task management
handoff-mcp task list --status-filter todo
handoff-mcp task update --id t1 --title "New task" --status todo --estimate-hours 2
handoff-mcp task log-time --task-id t1 --hours 0.5

# Task claims: every call is its own process, so name the owner
handoff-mcp task claim --task-id t1 --agent-id worker-a
handoff-mcp task release --task-id t1 --agent-id worker-a --revert-status review
handoff-mcp task reclaim --task-id t1 --reason "worker-a crashed"

# Session and metrics
handoff-mcp session load
handoff-mcp metrics
handoff-mcp dashboard
```

**Flags** follow the tool's own arguments (`tools/list`): `--due-date` is
`due_date`.

- An unknown flag, or a value of the wrong type (`--hours soon`), is an error,
  and nothing is written.
- A list takes one value, a comma-separated list or a JSON array
  (`--labels a`, `--labels a,b`, `--labels '["a, b"]'`). Where the list replaces
  a stored one, a blank value is an error and `'[]'` clears it.
- Text is passed on as typed. Write `--title=--force` for a value that starts
  with `--`.
- A flag given twice with different values is an error.
- `--dry-run` and other booleans need no value; every other flag does.
- `task update` takes the fields of the task as flags, `--task '{...}'`, or
  both. `--task-id` is the same as `--id`, and `--milestone ""`,
  `--start-date ""` and `--due-date ""` clear the value.

**Available groups:** `init`, `task`, `session`, `config`, `roadmap`,
`worktree`, `memory`, `referral`, `assignee`, `milestone`, `release-check`, `verify`,
`calendar`, `labels`, `project`, `metrics`, `capacity`, `schedule`, `dashboard`,
`next-step`, `timer`, `doc`, `report`, `review`, `trace`.

There is no command for the items of the User Review Board (`handoff_review_*`),
`handoff_doctor`, `handoff_events`, `handoff_overview` or the brainstorm tools.

`task claim`, `task release` and `task reclaim` are the CLI forms of
`handoff_claim_task`, `handoff_release_task` and `handoff_reclaim_task`.
`--agent-id` names the owner of a claim: `claim` and `release` require it, and
only the same ID can release a claim. `reclaim` releases anyone's claim, so
there it is optional and only recorded in the event log. A blank ID and the
reserved word `unknown` are refused. `claim` also takes `--session-id` and
`--lease-ttl <seconds>` (default 1800). `task update` takes an optional
`--agent-id` too: an update by the owner renews the lease, as it does over MCP,
and an update of a task someone else holds says so. The flag exists on the CLI
only: over MCP the identity is always the server's own.

A claim protects work in progress. It ends when the task leaves `in_progress`,
when the session it was made for is closed, and when its lease expires. Only
an expired lease changes the status, and only of an `in_progress` task, which
goes back to `todo`: a task that waits in `review` or `blocked` stays there.
`handoff_dashboard` ends expired claims of the calling project only; those of the other
projects it lists are shown as expired, and nothing is written there. Over
MCP a claim belongs to the caller's active session in this worktree, if there is
exactly one. A session saved from the CLI has no owner, so there a claim ends
with a session only when `--session-id` names it. A claim made for a closed
session is not tied to a session and says so. Merging sessions moves the claims
of the closed ones to the merged session. Claiming a leaf task without the
`schedule.estimate_hours` the project requires works, with a `CLAIM_NO_ESTIMATE`
warning: updates of the task are refused until the estimate is set.

A release needs a live claim: releasing a task that was never claimed or whose
claim has ended is refused and changes nothing. A `--revert-status` other than
the current status passes the same checks as a status update (the estimate
requirement, the orphan guard, the done guard, and for `done` checked criteria
and finished children), with no `--force`; `done` records `completed_at`. A
claim, release or reclaim that changes the status, and a lease that expires, is
followed up like a status update (`task.status_changed` event, `dev_stage`,
review board; a release also answers `plan_update_needed`). The answers of the
three commands carry `schedule_stale`.

Run `handoff-mcp --help` to see all groups, or `handoff-mcp <group> --help`
for actions within a group. See the
[CLI reference](https://github.com/alphaelements/handoff-mcp/wiki/Reference-CLI)
on the wiki for the full command list.

### Holding the documents lock from another program

A program that writes documents under `.handoff/docs/` itself, and has no
`flock` (a Node.js editor extension, for example), can keep other handoff-mcp
processes from rewriting documents while it writes. The lock protects
`.handoff/docs/` only: other processes still write tasks, config, sessions and
memory while you hold it.

```bash
handoff-mcp doc lock --hold [--max-hold-ms 15000] [--project-dir <path>]
```

1. Start it with standard input and output as pipes, and keep the input pipe
   open. With `/dev/null` or a closed standard input, a free lock is announced and
   released at once with exit 0.
2. Wait for the one line it prints once it holds the lock:
   `{"locked":true,"path":"/path/to/.handoff/docs.lock"}`. Nothing else goes to
   standard output; errors go to standard error.
3. Write your documents.
4. Close its standard input and wait for it to exit. Data written to standard
   input is ignored; only closing it releases the lock. It is also closed when
   your process is killed. This also ends the wait for a lock that someone else
   holds.

| Exit code | Meaning |
|---|---|
| 0 | Standard input was closed and the lock was released |
| 1 | Never held, or could not be announced or watched: another process kept the lock longer than `HANDOFF_DOCS_LOCK_TIMEOUT_MS` (20000), standard input was closed while waiting, there is no `.handoff/`, the lock file cannot be created, or the command line is wrong. Also: the lock file was removed or replaced while held, so what you wrote was not protected from programs that lock only that file (handoff-mcp processes are still kept out) |
| 3 | `--max-hold-ms` (default 15000, counted from taking the lock) passed with standard input still open. The lock was released, so treat what you wrote after that as unprotected |

Check the exit code: 0 is the only one that says the lock was yours until you
let go. Do not delete `docs.lock`. On Unix, handoff-mcp also locks the
`.handoff/` directory, so another handoff-mcp process cannot take the lock after
the file was removed or replaced; a program that locks only `docs.lock`, or an
older handoff-mcp, can. A removed or replaced lock file is noticed on Unix only;
on Windows, exit 0 does not rule it out, and there is no directory lock.

Derived JSON files such as `docs/_trace_report.json` are not covered by the lock:
a command that only rewrites them does not take it.

While you hold the lock, do not call any handoff-mcp command or MCP tool that
writes documents, including task updates that change a status or requirement
links. That call would wait for your own lock. Nested use like this is not
supported. There is no MCP tool for holding the lock.

### Holding the review board lock from another program

A program that writes `.handoff/review_board.md` itself can keep handoff-mcp from
writing it at the same time, so that neither loses what the other wrote:

```bash
handoff-mcp review lock --hold [--max-hold-ms 3000] [--project-dir <path>]
```

It works like `doc lock` above, with the same steps and exit codes, on
`.handoff/review_board.lock`. What differs:

- Read the board after the `locked` line, not before: another process may have
  changed it while you waited.
- The default `--max-hold-ms` is 3000. Other writers wait 5 seconds for the lock
  and then fail, so hold it only for the read and the write.
- While you hold it, do not call a tool that writes the board. This includes a
  task update that moves a task into or out of `review`.

## MCP Resources

| URI | Description |
|-----|-------------|
| `handoff://sessions` | Active session data (JSON) |
| `handoff://config` | Project configuration (TOML) |

## Recommended CLAUDE.md Setup

Run `handoff-mcp setup` in the project (see [Project sections and commands](#project-sections-and-commands)), or copy the templates by hand: [`templates/claude-md-section.md`](templates/claude-md-section.md) declares that the project uses handoff-mcp and points to the `handoff` skill for the full procedure, and the `templates/claude-md-*.md` files hold the Build & Test, Coding Rules, Project Structure and Documentation Contract sections. Plugin users get the skill automatically; non-plugin users should copy `skills/` to `~/.claude/skills/`.

The `Session Handoff` section also sets these project rules. Edit them to fit your project:

| Rule | Default in the template |
|------|-------------------------|
| Where requirements and plans live | `.handoff/` documents, unless the Documentation Contract section names another source of truth; one copy only and no hand-written progress file |
| How a plan is saved | `doc_type="plan"` with `layer="requirement"` and `PL-` headings numbered across the whole project; without the layer no plan item is created. The first document with a layer turns on requirement-link checks for every task |
| New tasks | When the project has a plan: linked to the `PL-` item they belong to, with the milestone of that item. A task that fits no item is reported, and the plan is not changed without you |
| Design decisions the spec does not settle | The agent continues with the option it recommends and records the decision on the User Review Board for you to confirm later. Pushing, publishing, deleting data, irreversible migrations, costs, contracts, rewriting a baseline you approved, merging into the default branch and the `stop` conditions of a plan always wait for your answer |

To be asked before every design decision instead, set `[session_loop] decision_mode = "ask"` in `.handoff/config.toml`, as the section says.

`handoff-mcp setup` leaves an existing `Session Handoff` section as it is. To get the new text, copy it from the template, or run `handoff-mcp setup --force`. That runs the full setup and, without asking, removes everything from the `Session Handoff` heading to the next level 1 or level 2 heading, including your own edits, and adds the new section at the end of the file. Commit or back up `CLAUDE.md` first.

## Skills

This repository includes skill files that make handoff behavior automatic in Claude Code:

| Skill | Purpose |
|-------|---------|
| `handoff` | Core session lifecycle, task management, metrics, scheduling |
| `handoff-getting-started` | First steps: from an empty directory to one finished task, in seven steps |
| `handoff-load` | Quick session-start procedure |
| `handoff-docs` | Document management — save, search, verify, import, family tree |
| `handoff-trace` | V-model traceability — setup, coverage, suspects, verification campaigns, approval, baselines, reports |
| `handoff-requirements` | Writing V-model items — IDs, attributes, acceptance criteria, templates, requirement trees |
| `handoff-gui-requirements` | GUI requirements — from brainstorm to a recorded visual regression verdict |
| `handoff-memory` | Memory CRUD, conflict handling, cleanup |
| `handoff-report-schedule` | Recurring weekly / monthly reports via `/schedule` (cloud agents), cron examples, PDF re-rendering of past reports |
| `handoff-refer` | Cross-project referrals |
| `handoff-import` | Bulk import from documents |

**Plugin users**: all skills are included automatically.

**Manual setup**: copy the skills to your user skills directory:

```bash
cp -r skills/* ~/.claude/skills/
```

## Compatibility

- **Claude Code** — fully supported (stdio transport)
- **Other MCP clients** — any client supporting the MCP stdio transport

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for local development gates, including
the performance budget harness for changes to the storage/handler layers.

### Build and test flow

All integration tests live in a single test binary, `tests/integration/main.rs`
(one module per former `tests/<name>.rs` file), so the suite links once instead
of ~185 times. Run everything with `cargo test --test integration`, or one
module with `cargo test --test integration -- <module>::`.

- **Pre-commit (lefthook, fast feedback, under 60s for a typical 1-3 file
  change)**: `cargo fmt --check`, `cargo clippy` (default features), the
  plugin/workflow/npm sync and unit checks, and only the tests *related* to the
  staged `.rs` files (each file stem is used as a test-name filter against the
  lib unit tests and the `integration` binary). There is no pre-push hook.
- **CI on merge requests (`.gitlab-ci.yml`)**: the full suite
  (`cargo test --test integration`), clippy with and without `bundled-typst`,
  the Windows `cfg(windows)` clippy check, workflow/npm tests, the typst
  version-alignment check, and the security scans (`cargo audit`,
  `cargo deny`, `gitleaks`). Until the runner is connected, run these locally
  before opening a merge request.
- **Releases (GitHub Actions, `release.yml`)**: unchanged tag-triggered build,
  verification, and publish; builds run with `CARGO_INCREMENTAL=0`.

### Incremental builds and disk usage

Local builds use cargo's incremental compilation (`scripts/cargo-env.sh` no
longer sets `CARGO_INCREMENTAL=0`), so a one-line change re-checks in seconds
instead of rebuilding the crate. The trade-off is that the incremental cache
grows with every distinct source state and feature-flag combination, and cargo
never garbage-collects old sessions. To keep disk usage bounded:

- run `cargo clean` (or delete the target directory) when it grows past what
  you are willing to spend; a typical development target directory is tens of
  GB, and a neglected one can reach hundreds of GB;
- to drop only the incremental caches, delete `<target-dir>/*/incremental`
  (they are rebuilt on demand);
- `.cargo/config.toml` can redirect `target-dir` to a larger or non-synced
  volume, which also keeps container and host artifacts apart.

## License

MIT
