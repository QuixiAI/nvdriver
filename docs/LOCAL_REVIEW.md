# Local code review workflow

Reviewing only on GitHub is slow and, for in-progress work, empty:

- The CodeRabbit app answers a push in **2-6 minutes** (up to 15).
- It **skips draft PRs**. A draft gets a "Draft PR not reviewed" comment and a
  passing check with **no findings at all**, which reads like "reviewed, clean"
  unless you check.

Two review CLIs are installed on this machine and answer in about a minute, so a
branch can be reviewed *before* it is pushed instead of after. **This is now a
required step of the PR workflow**, not an optional extra.

## Installed

| Tool | Version | Path | What it does |
|---|---|---|---|
| CodeRabbit CLI (`coderabbit`, alias `cr`) | 0.9.7 | `~/.local/bin/cr` | Same review service as the GitHub app, run against the local git tree. Signed in here: `cr doctor` passes every check. |
| Open Code Review (`ocr`) | 1.14.5 | `/usr/local/bin/ocr` | Alibaba's `open-code-review`. Run in *delegation* mode it selects files and resolves rules and leaves the actual reading to the agent, so it needs no LLM key of its own. Skill: `.agents/skills/open-code-review-delegate/`. |
| `crush` | 0.104.0 | `/usr/local/bin/crush` | General agent CLI; last-resort second opinion. |
| `ollama` | - | `/usr/local/bin/ollama` | Offline models (`qwen3:30b-a3b`, `deepseek-r1:8b`, ...) for when the network or review credits are unavailable. |

## Required step

Before opening a PR, or after pushing a fix to one:

```sh
# committed work on the branch, against master
cr review --committed --base master --agent

# while iterating, before the change is committed
cr review --uncommitted --include-untracked --agent
```

- Parse the last JSON line: `{"type":"complete","status":"review_completed",
  "findings":N,"reviewedFiles":[...]}`. Exit status is 0 even with findings; use
  `--gate major` if you want a non-zero exit at or above a severity.
- Fix everything critical/major before the PR goes up. For minor findings, say why
  they are left.
- Put the result in the PR body, one line:

  ```
  Local review: `cr review --committed --base master --agent` -> 0 findings (3 files).
  ```

- Then let the GitHub app run as usual. The local run is the fast loop; the GitHub
  check is the record other people see. Neither replaces the `AGENTS.md` parity
  rules or the `tools/validate_all.sh` gate.

## Review budget

The CLI spends the repository's free OSS quota: **3 reviews per rolling hour**.
`cr usage` is the authority:

```
Repository     : QuixiAI/nvdriver
Remaining      : 0 of 3
Window         : rolling 1 hour
Next available : in 54 minutes
```

Once the quota is gone, `cr review` exits 1 with
`{"type":"error","errorType":"rate_limit","recoverable":true,...}` and produces no
review. Plan for it:

- Spend the three on the states that matter, not on every intermediate commit.
- Iterate with `ocr delegate` (no quota, no external model) or a local `ollama` model,
  and save CodeRabbit for the state that is about to be pushed.
- `cr usage` before a review costs nothing and avoids the surprise.

## Command reference

```sh
cr doctor                              # auth, backend and repo readiness
cr review --committed --base master    # this branch vs master (plain text)
cr review --committed --base master --agent   # JSON-lines findings for an agent
cr review --uncommitted --include-untracked   # working tree, including new files
cr review --gate major                 # exit 2 if a finding is >= major
cr review --fresh                     # ignore the previous local checkpoint
cr pullrequest <number>               # inspect an already-reviewed GitHub PR
cr stats / cr usage                    # local history and included-review budget
```

Delegation-mode review with no external key (the agent reads the diffs itself):

```sh
ocr delegate preview --format json [--from master]
ocr delegate rule --format json <path...>
git --no-pager diff --no-ext-diff --no-textconv --no-color <merge_base>..<to> -- "<path>"
```

## Verified today

On `fix/gsp-abi-value-validation` (#51), reviewing 3 files against `master`:

```
$ cr review --committed --base master --agent
{"type":"complete","status":"review_completed","findings":0,
 "reviewedFiles":["kernel-open/nvidia/rmapi_node.c",
                  "src/nvidia/kernel/rmapi_node.rs",
                  "src/nvidia/src/gpu/gsp_rpc.rs"],"outcome":"completed"}
```

Exit 0, about one minute, matching the GitHub check (`CodeRabbit: SUCCESS`,
no inline comments) that took several minutes and only ran once the PR left draft.

This document went through the same loop: the first run raised 2 minor findings (plain
`--uncommitted` skips new files; a stale local `master` as `--base`), the re-run raised 1
more (force-updating local `master` can drop divergent commits), and the third run hit
the hourly quota - which is what the budget section below is for.

## Gotchas

- `cr review` reads **tracked** changes by default; commit first, or pass
  `--uncommitted --include-untracked` (plain `--uncommitted` skips files that were
  never added).
- `--base <branch>` resolves a **local** ref, so a stale local `master` folds
  already-upstream commits into the review, and on a fresh clone the ref does not
  exist at all. Use the remote-tracking ref (`--base origin/master`, verified
  here), or fast-forward the local branch yourself with `git switch master && git
  merge --ff-only origin/master` (which refuses if the two have diverged); `git
  fetch` alone updates only `origin/*`.
- The review is sent to CodeRabbit's service (free for this public OSS repo) and
  counts against the 3-per-hour quota above. `ocr delegate` mode sends nothing.
- A local review of a **draft** PR's branch is the only review it will get until
  the PR is marked ready.
