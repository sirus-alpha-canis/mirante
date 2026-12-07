# Security

## Reporting a vulnerability

Please report security problems privately, not in a public issue: use GitHub's
**Report a vulnerability** button on this repository's **Security** tab (private
vulnerability reporting). Say what you found, how to reproduce it, and what an attacker
gains. The maintainer aims to answer within a week. Mirante is an early prototype kept by
one person, so there is no bounty, but you will be credited in the fix unless you prefer
not to be.

Only the latest `main` is supported; there are no released versions yet.

## Threat model, in short

Mirante runs coding agents on your machine, as your user, and never on a server. What it
defends, and what it cannot:

- **The daemon socket is local only.** No TCP port, no remote access. The socket lives in
  `~/.mirante` (mode `0700`), is mode `0600`, and the daemon checks the peer's uid.
- **Agents are not people.** The daemon tells a person (the app, the CLI) from a process in
  a Mirante-launched agent's process tree, and gives agents a short allowlist: report their
  own hook events, read and propose memory for their own task, propose skills, read status.
  They cannot create or steer tasks, answer permission requests, or accept proposals.
  Methods are person-only unless listed (fail closed).
- **Nothing is auto-approved.** Mirante never passes skip-permission flags. Each permission
  request is answered once, by a person. Memory and skill decisions also ask the person to
  type the verb on the terminal (an intent check; the boundary is the daemon refusing
  agents).
- **git is hardened.** Agents write the worktrees; the daemon's git calls override every
  config key that could run code (hooks, fsmonitor, filters, diff drivers, pager, ssh and
  credential helpers), clear redirecting `GIT_*` variables and ignore replace refs.
- **Untrusted text is labeled.** Memory notes and attached context given to an agent are
  wrapped as untrusted data and cannot close their own wrapper.
- **Skills are signed.** Each accepted skill version is hashed and signed with a local
  ed25519 key (`ssh-keygen -Y`), and checked again before every injection.
- **Redaction is best effort.** Credential patterns are masked in step summaries and
  agent-written proposals. It lowers what leaks; it guarantees nothing.
- **Working in place is the person's choice.** A task can run in the person's own checkout
  instead of a Mirante worktree. The agent then writes to the real checkout, which is no
  worse than starting `claude` or `codex` there by hand, and nothing auto-approves: trust is
  refused for such a task, Claude starts in manual mode (and may not write the checkout's
  `.mirante/` memory), Codex keeps its sandbox and asks for anything beyond it.
  - Repo memory: Claude's deny rule names the checkout as given and as the filesystem
    spells it; on a case-insensitive volume a write spelled differently (`.MIRANTE/`) is not
    matched. Codex's `workspace-write` sandbox has no per-path deny, so a Codex task in
    place can write `.mirante/`: the cockpit warns before sending one and the task records
    it. Either way, a note an agent writes by hand is never taken as reviewed: it shows as
    unreviewed until a person accepts its exact content.
  - One in-place task per checkout: a unique index in the daemon's SQLite store holds the
    lock across restarts, and a second task is refused, naming the first.
  - The path is realpathed and must be the git top level, outside `~/.mirante`, the
    worktrees root, `$HOME` and `/`, and must not hold `~/.mirante` or the worktrees root;
    it is checked again at every access, and again after a diff or file read returns.
  - Deleting or recovering such a task never removes the folder, the branch or the changes.
  - A branch switch under the agent is flagged, and auto-resume stops until it is back.
  - The person's concurrent edits are not prevented; the "since task start" diff tells them
    apart.
  - "Since task start" snapshots write nothing to the person's repository: the snapshot
    objects live under `~/.mirante/tmp/snapshots/<task>/` (git reads the repository's own
    objects beside them as an alternate; it may refresh the timestamp of an object the
    repository already has) and go when the task is deleted. Each snapshot git run is
    time-limited. Filters are not run (no hooks, fsmonitor or clean/smudge filters), so a
    Git LFS or git-crypt file is hashed as stored on disk. If the snapshot before the
    task's first session fails, the task says so and "since task start" stays off for it
    (a later snapshot would hide what the first session changed); Uncommitted still works.
  - Known limit: submodules are not recursed. A submodule's own uncommitted changes do not
    show in either diff scope (only a moved submodule commit does).
  - **Residual risk:** an in-place agent is recognised by its process tree, tty and
    environment markers. There is no cwd fallback for a person's checkout (so the person's
    own terminal there stays a person), so an agent that scrubs its environment and escapes
    its process tree and tty would be seen as a person. Identity checks are defence in
    depth, not a sandbox (see below).

**Same-uid limits.** Agents run as you. A prompt-injected agent with shell access can read
anything you can, including `~/.mirante` and the skills signing key, and it can open the
socket. The identity check stops it from acting *as a person through the daemon*, and the
signature catches skill edits made outside Mirante; neither is a sandbox against a process
running as your user. Use the agents' own sandboxes and permission modes for that.

Out of scope: attacks that need root or another local user's account, a compromised agent
CLI or model provider, and the unsigned app bundle being replaced on disk (build it
yourself; signed releases are planned).
