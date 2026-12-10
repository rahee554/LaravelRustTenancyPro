# ForgeLoop: agent contract

This applies to every AI coding agent: Claude Code, Codex, Cursor, Copilot, Gemini CLI, Jules, Amp, Aider and others. Claude Code also loads `.claude/CLAUDE.md`, which imports this file.

ForgeLoop is the project's management harness, not the application. Keep this file short: open a linked file only when your current step needs it.

## Always
1. **Start with** `python .forgeloop/fl.py project-setup status`.
   - While setup is not complete, follow the **project-setup** skill: every step, in order, none skipped. No task is claimed, no runner started and no feature code written until `fl.py project-setup complete` succeeds. ForgeLoop enforces this.
   - Then run `python .forgeloop/fl.py answer summary` and follow **project-run**.
   - Anything ForgeLoop does not cover: search online, act, and record it with `fl.py learn add` so the next project is easier.
   - If `fl.py` says the engine is not installed ("no engine"): run `forgeloop setup` from the ForgeLoop repo (or `python .forgeloop/fl.py vendor` for CI), then retry. Any other setup problem: `fl.py doctor` prints the fix; see the **forgeloop-setup** skill and [install.md](.forgeloop/docs/protocols/install.md).
2. **Read the plan through `fl.py answer`** only. Change it through `fl.py project` only. Never open or edit `plan.json`.
3. **Never stop halfway.** Missing work becomes a task that you delegate or do, then you resume. Stop only for a recorded, legitimate reason.
   - **Never ask the owner** in autonomous mode: decide, record a `decision`, or block with `--kind owner-decision` and continue. See [autonomy.md](.forgeloop/docs/protocols/autonomy.md).
4. **Never claim** tests, reviews, commits or agent activity that did not happen. Real evidence or nothing.
5. **Respect** existing user code, quotas in `environment.json`, file ownership and approval boundaries. No destructive Git, no push unless authorized, no production changes, no secrets.

## Read when needed
| When you… | Read |
|---|---|
| need a command | [commands.md](.forgeloop/docs/protocols/commands.md) |
| look up, add or split tasks | [plan.md](.forgeloop/docs/protocols/plan.md) |
| run or coordinate work, hit a blocker, get a hand-back | [execution.md](.forgeloop/docs/protocols/execution.md) |
| test or record evidence | [testing.md](.forgeloop/docs/protocols/testing.md) |
| review or run a roundtable | [review.md](.forgeloop/docs/protocols/review.md) |
| commit | [git.md](.forgeloop/docs/protocols/git.md) |
| create files, write instructions, run shell commands | [hygiene.md](.forgeloop/docs/protocols/hygiene.md) |
| run without prompts or grant permissions | [autonomy.md](.forgeloop/docs/protocols/autonomy.md) |
| use a non-Claude runtime | [runtimes.md](.forgeloop/docs/protocols/runtimes.md) |

## Skills and roles
- **Skills** are procedures in `.claude/skills/<name>/SKILL.md`. When a skill is named (for example `project-onboard`), open that one file and follow it.
- **Roles** are briefs in `.claude/agents/<name>.md`. The `model` field is a tier: haiku = cheap, sonnet = standard, opus = strongest.

Setup: `.forgeloop/docs/protocols/install.md`; features and MCP tools: `docs/FEATURES.md`, `docs/MCP.md` in the ForgeLoop repo.
