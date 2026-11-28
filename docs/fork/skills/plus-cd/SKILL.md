---
name: plus:cd
description: "Move one or more Claude agents in herdr to a new directory (a moved or new checkout) with agents_change_dir, then check read-only what did not follow and give the user one short report with the exact commands left to run. Use when the user says move, relocate or cd agents or tabs to another folder or checkout. Never edits ~/.claude.json or any config itself."
argument-hint: "<new dir> [agents | group]"
user-invocable: true
---

# plus:cd: move agents to a new directory

`agents_change_dir` types Claude's own `/cd` into an idle agent: same session, new directory, and herdr
then resumes it there. Your job is the judgment around it. **You never edit Claude's config, project
files or settings**: you inspect read-only and tell the user what to run.

## 1. Preflight
- **The directory:** `<new>` exists and is absolute. Same repository as `<old>`? `git -C <new> status -sb`
  and, if `<old>` still exists, `git -C <old> status -sb` (branch, dirty files). A different branch or
  uncommitted work in the old checkout: say so before moving.
- **Which agents:** the ones the user named, else the tabs whose directory is `<old>` (`agents_list`,
  `agents_get`). Only **Claude** agents move (others: say so and skip them).
- **Their state:** only idle agents move. A working or blocked one: ask the user (wait, or skip). A suspended
  one must be activated first; ask before activating one your user suspended. Never move yourself
  mid-turn; if you are one of them, move the others first and ask the user to run `/cd <new>` in your tab.

## 2. Move
- Per agent: `agents_change_dir target=<agent> cwd=<new>`. It returns once `/cd` is typed.
- Confirm each: `agents_actions` shows a `change_dir_result` line (ok, or failed: refused / expired), or
  `agents_read` the tab for Claude's `Moved to <new>` (or `Already in`). A trust question ("Yes, move here /
  No, stay put") waits for the user: tell them. `Staying in`, `Can't move to` or `Couldn't …`: not moved.

## 3. Check what did not follow (read-only, names only)
Never read secret values into your context: no env values, header values, tokens or file contents.
- **Local MCP servers** in `~/.claude.json` (`$CLAUDE_CONFIG_DIR/.claude.json` when set). First list the
  project keys that match: `jq -r '.projects | keys[]' <file> | grep -F -e '<old>' -e '<new>'` (a key may be
  a parent folder or the git root). For each server under the old key's `mcpServers` and missing under the
  new one, read only `.type`, `.command`, `.url` (drop its `?query`), `.args` (replace anything that looks
  like a token or key with `<…>`), and the **keys** of `.env` and `.headers`:
  `jq '.projects["<key>"].mcpServers["<name>"] | {type, command, url, args, env: (.env // {} | keys), headers: (.headers // {} | keys)}' <file>`.
- **Untracked or ignored project files** in `<old>` missing in `<new>`: `.mcp.json`, `CLAUDE.local.md`,
  `.env*`, tool-specific env files, and `.claude/settings.local.json` (present or absent only: its hooks
  and permissions stay behind). `git -C <old> status --ignored --porcelain` narrows it down; names only.
- **Memory:** under `$CLAUDE_CONFIG_DIR/projects` (else `~/.claude/projects`), the folder is the path with
  every character but letters and digits as `-`. An old key with a `memory` folder or link and a new key
  without one: offer `! ln -s <projects>/<old key>/memory <projects>/<new key>/memory` (create
  `<projects>/<new key>` first if missing).
- **Processes still working in `<old>`** (dev servers, watchers): `lsof -d cwd -Fpn | grep -B1 "^n<old>"`.
- **Worktrees** that point at the old checkout: `git -C <new> worktree list`.
- **`<old>` is gone** (moved, deleted): skip the file and git comparisons; still check the `.claude.json`
  keys and the memory folder keyed by the old path string.

Skip what does not matter (a cache, a build folder). Keep what would break the agent's work.

## 4. Report: one message to the user
Grouped list, exact commands, no essay:

```
Moved to <new>: lead, api, docs (3). Skipped: ci (working, asked to wait).
Fine: branch main, clean; memory linked.
Needs you:
- MCP `db` (local to the old folder): ! (cd <new> && claude mcp add db --scope local -e DB_TOKEN=<…> -- db-mcp --ro)
  (DB_TOKEN: your password manager, or the old entry in ~/.claude.json)
- Ignored files: ! cp <old>/.env.local <old>/CLAUDE.local.md <new>/
- Memory: ! ln -s <projects>/<old key>/memory <projects>/<new key>/memory
- Dev server still runs in <old> (pid 4242): stop it and start it in <new>.
Then run /mcp in each moved agent to reconnect.
```

- `claude mcp add --scope local` belongs to the directory it runs in: always `(cd <new> && …)`, or say to
  run it in the moved agent's tab. Rebuild it from the fields above: `--transport` from `type`, the URL or
  `-- <command> <args>`, `-e KEY=<…>` per env key, `--header "Name: <…>"` per header key; say where each
  `<…>` comes from.
- One report for all agents together. Nothing to do: say "nothing else needs you".
