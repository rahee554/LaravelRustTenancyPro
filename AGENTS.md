# AxonLoop: agent contract

This applies to every AI coding agent (Claude Code also loads `.claude/CLAUDE.md`, which imports this file). AxonLoop is the project's management harness, not the application. Open a linked file only when your current step needs it.

## Always
1. **Start with** `python .axonloop/axonloop.py project-setup status`.
   - While setup is not complete, follow the **project-setup** skill: every step, in order. A step the project does not need is skipped with `axonloop.py project-setup skip STEP "why"` (research, environment, tailor only; `project-setup batch FILE` does several at once). No task is claimed, no runner started and no feature code written until `axonloop.py project-setup complete` succeeds. AxonLoop enforces this.
   - If SessionStart reports a pending upgrade, follow `axonloop update prompt` and acknowledge the current version report before new feature work.
   - Then run `python .axonloop/axonloop.py answer summary` and follow **project-run**.
   - Anything AxonLoop does not cover: search online, act, and record it with `axonloop.py learn add`.
   - "no engine": run `axonloop setup` from the AxonLoop repo (or `python .axonloop/axonloop.py vendor` for CI), then retry. Other setup problems: `axonloop.py doctor` prints the fix; see the **axonloop-setup** skill and [install.md](.axonloop/docs/protocols/install.md).
2. **Read the plan through `axonloop.py answer`** only. Change it through `axonloop.py project` only. Never open or edit `plan.json`.
   - **Launch first.** Before any task is planned or imported, decide from the owner's intent what the first demo or alpha needs (core) and what waits (extra): `axonloop.py project launch demo --core "..." --extra "..."` (or `alpha`). Give every task a tier: `base` (groundwork), `core`, `extra`. Work is picked in that order; `answer launch` shows what is left.
3. **Never stop halfway.** Missing work becomes a task that you delegate or do, then you resume. Stop only for a recorded, legitimate reason.
   - **Decide, do not ask.** Work out the intent from the project's scope, principles and earlier decisions (`axonloop.py answer policy`), take the reasonable option, record it with `axonloop.py project decision` and continue. Only money, credentials, legal and production impact go to the owner (`project ask --owner-only`); the Opus decision supervisor answers every other question, and your recommended option is the fallback. In autonomous mode never ask the owner: record a `decision`, or block with `--kind owner-decision`, and continue ([autonomy.md](.axonloop/docs/protocols/autonomy.md)). The question tool is disabled there: an unanswered question is a stall.
   - **Work comes first.** Running or review tasks keep going while setup is finished alongside. A tool that refuses a write twice: stop retrying; change the file with `python .axonloop/axonloop.py fileops ...`, or block the task.
   - **Blocked? Diagnose, fix, retry once, park.** `axonloop.py commands run NAME` names the cause of a failure and fixes the safe ones; `envfile` handles `.env` (you cannot read it; it never prints values); `commands check` says what is missing first. A real secret or admin right is one owner request, then take another task.
   - **A failed review sends the task back for rework** (after three failures the supervisor decides: one more round, split, change the acceptance or cancel). Fail a review only for a defect that matters, with the exact input or line; the rest is a follow-up. Review once, with evidence; never re-review unchanged work.
4. **Never claim** tests, reviews, commits or agent activity that did not happen. Real evidence or nothing. Use `verify-code --task ID` and independent logic review before tests; queue stale required tests in background and fill independent slots. Do not wait in an agent turn for the suite or treat preflight as a passing test.
5. **Respect** existing user code, quotas in `environment.json`, file ownership and approval boundaries. No destructive Git, no push unless authorized, no production changes, no secrets.
6. **Ask the graph before you read.** With a code graph (`axonloop.py answer graph status`), find code with `answer graph def|callers|callees|outline|path|explain` (MCP tool `graph`) and Read only the lines it returns. No graph, a `stale` row or an uncovered file: read the file as before (**project-graph** skill).

## Read when needed
| When you… | Read |
|---|---|
| need a command | [commands.md](.axonloop/docs/protocols/commands.md) |
| look up, add or split tasks | [plan.md](.axonloop/docs/protocols/plan.md) |
| run or coordinate work, hit a blocker, get a hand-back | [execution.md](.axonloop/docs/protocols/execution.md) |
| test or record evidence | [testing.md](.axonloop/docs/protocols/testing.md) |
| review or run a roundtable | [review.md](.axonloop/docs/protocols/review.md) |
| commit | [git.md](.axonloop/docs/protocols/git.md) |
| create files, write instructions, run shell commands | [hygiene.md](.axonloop/docs/protocols/hygiene.md) |
| run without prompts or grant permissions | [autonomy.md](.axonloop/docs/protocols/autonomy.md) |
| use a non-Claude runtime | [runtimes.md](.axonloop/docs/protocols/runtimes.md) |

## Skills and roles
- **Skills** are procedures in `.claude/skills/<name>/SKILL.md`. When a skill is named, open that one file and follow it. Five routers (`router-setup`, `router-plan`, `router-run`, `router-quality`, `router-docs`) say which file fits; the detailed skills are not listed, so open them by path.
- **Roles** are briefs in `.claude/agents/<name>.md`. The `model` field is a tier: haiku = cheap, sonnet = standard, opus = strongest.

Setup: `.axonloop/docs/protocols/install.md`; features and MCP tools: `docs/FEATURES.md`, `docs/MCP.md` in the AxonLoop repo.
