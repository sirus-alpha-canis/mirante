//! Plain-text tables. Colors only on a terminal (`color` = stdout is a tty).
use mirante_core::dna::untrusted::line;
use mirante_core::model::{AgentKind, Lifecycle, PermissionRequest, Status};
use mirante_ipc::types::{
    AnchorView, BootState, DoctorReport, GroupView, MemView, NoteSummary, NoteView, PermissionView, ProposalView,
    RepoOrigin, SkillProposalView, SkillSummary, SkillView, SystemView, TaskView, TenantView,
};

/// A proposal as the review prompt shows it: status, title (or the person's new title),
/// kind, origin, redactions, cited code and body. Control characters are stripped (the text
/// came from an agent and goes to a terminal).
pub fn proposal(p: &ProposalView, new_title: Option<&str>) -> String {
    let mut out = format!("Proposal {} ({}, {} from {})\n", p.id, p.status, p.kind, p.origin);
    out.push_str(&format!("  title: {}\n", line(&p.title, 200)));
    if let Some(t) = new_title {
        out.push_str(&format!("  new title: {}\n", line(t, 200)));
    }
    if p.redactions > 0 {
        out.push_str(&format!("  redactions: {} secret(s) masked\n", p.redactions));
    }
    for a in &p.anchors {
        let symbol = a.symbol.as_deref().map(|s| format!(" ({})", line(s, 100))).unwrap_or_default();
        out.push_str(&format!(
            "  cites: {}:{}-{}{symbol} @ {}\n",
            line(&a.path, 300),
            a.start,
            a.end,
            &a.commit[..a.commit.len().min(7)]
        ));
    }
    out.push('\n');
    for l in p.body.lines().take(40) {
        out.push_str(&format!("  | {}\n", line(l, 300)));
    }
    if p.body.lines().count() > 40 {
        out.push_str("  | …\n");
    }
    out
}

/// One anchor in `mirante memory check`: `state  slug  path:start-end`, then the reason
/// when there is one. Text from notes goes to a terminal: controls stripped.
pub fn check_line(state: &str, slug: &str, path: &str, start: u32, end: u32, reason: Option<&str>) -> String {
    let mut out = format!("{}  {}  {}:{start}-{end}", line(state, 20), line(slug, 120), line(path, 300));
    if let Some(r) = reason.filter(|r| !r.is_empty()) {
        out.push_str(&format!("  {}", line(r, 300)));
    }
    out
}

/// A note file `check` could not read or parse: `invalid  file  error`. Both come from the
/// repo (the error quotes the file's text): controls stripped.
pub fn invalid_line(file: &str, error: &str) -> String {
    format!("invalid  {}  {}", line(file, 200), line(error, 300))
}

/// What `check` says about an anchor the daemon reported (a relocated one: where it is now).
pub fn anchor_reason(a: &AnchorView) -> Option<String> {
    match (a.now_start, a.now_end, &a.reason) {
        (Some(s), Some(e), _) if a.state == "relocated" => Some(format!("now at lines {s}-{e}")),
        (_, _, r) => r.clone(),
    }
}

fn review_label(reviewed: bool) -> &'static str {
    if reviewed {
        "reviewed"
    } else {
        "unreviewed"
    }
}

/// Notes as a table: state, review, kind, slug, title (retired ones say so).
pub fn notes_table(notes: &[NoteSummary]) -> String {
    let mut out =
        format!("{}{}{}{}{}\n", fit("STATE", 13), fit("REVIEW", 11), fit("KIND", 9), fit("SLUG", 32), "TITLE");
    for n in notes {
        let state = if n.status == "retired" { "retired".to_string() } else { line(&n.state, 12) };
        out.push_str(&format!(
            "{}{}{}{}{}\n",
            fit(&state, 13),
            fit(review_label(n.reviewed), 11),
            fit(&line(&n.kind, 8), 9),
            fit(&line(&n.slug, 31), 32),
            line(&n.title, 120)
        ));
    }
    out
}

/// One note in full: title, state, review, the code it cites, links, then the body.
pub fn note_view(n: &NoteView) -> String {
    let s = &n.summary;
    let mut out = format!("{}  ({})\n", line(&s.title, 200), line(&s.slug, 120));
    out.push_str(&format!(
        "  {} · {} · {} · {} · source {}\n",
        line(&s.kind, 20),
        line(&s.status, 20),
        line(&s.state, 20),
        review_label(s.reviewed),
        line(&n.source, 120)
    ));
    for a in &s.anchors {
        let symbol = a.symbol.as_deref().map(|x| format!(" ({})", line(x, 100))).unwrap_or_default();
        let why = anchor_reason(a).map(|r| format!(": {}", line(&r, 300))).unwrap_or_default();
        out.push_str(&format!(
            "  cites: {}:{}-{}{symbol} @ {}  {}{why}\n",
            line(&a.path, 300),
            a.start,
            a.end,
            &a.commit[..a.commit.len().min(7)],
            line(&a.state, 20)
        ));
    }
    let slugs = |v: &[String]| v.iter().map(|x| format!("[[{}]]", line(x, 120))).collect::<Vec<_>>().join(", ");
    if !n.links.is_empty() {
        out.push_str(&format!("  links: {}\n", slugs(&n.links)));
    }
    if !n.backlinks.is_empty() {
        out.push_str(&format!("  backlinks: {}\n", slugs(&n.backlinks)));
    }
    out.push_str(&format!("  file: {}\n\n", line(&n.path, 500)));
    for l in n.body.lines() {
        out.push_str(&format!("  | {}\n", line(l, 500)));
    }
    out
}

/// The review queue: full id (what `accept` takes), status, origin, kind, title.
/// Sub-tasks agents proposed: one line each (agent text through `line`).
pub fn spawn_table(ps: &[mirante_ipc::types::SpawnProposalView]) -> String {
    let mut out =
        format!("{}{}{}{}{}\n", fit("ID", 38), fit("STATUS", 10), fit("AGENT", 7), fit("PARENT", 24), "SUB-TASK");
    for p in ps {
        let pr = &p.proposal;
        let name = pr.title.clone().unwrap_or_else(|| pr.goal.lines().next().unwrap_or("").to_string());
        out.push_str(&format!(
            "{}{}{}{}{}\n",
            fit(&line(&pr.id, 37), 38),
            fit(pr.status.as_str(), 10),
            fit(pr.agent.as_str(), 7),
            fit(&line(&p.parent_branch, 23), 24),
            line(&name, 120)
        ));
    }
    out
}

/// One proposed sub-task in full, before the person decides (agent text through `line`).
pub fn spawn_proposal(p: &mirante_ipc::types::SpawnProposalView) -> String {
    let pr = &p.proposal;
    let mut out = format!(
        "Sub-task {} proposed by the agent of {} ({}), {}\n",
        pr.id,
        line(&p.parent_branch, 200),
        line(&p.parent_title, 120),
        pr.status.as_str()
    );
    if let Some(t) = &pr.title {
        out.push_str(&format!("  title: {}\n", line(t, 200)));
    }
    out.push_str(&format!("  agent: {}\n", pr.agent.as_str()));
    if let Some(w) = &pr.why {
        out.push_str(&format!("  why: {}\n", line(w, 500)));
    }
    if !p.repos.is_empty() {
        out.push_str(&format!("  repos: {}\n", p.repos.iter().map(|r| line(r, 100)).collect::<Vec<_>>().join(", ")));
    }
    out.push_str("  goal (written by the agent):\n");
    for l in pr.goal.lines().take(60) {
        out.push_str(&format!("  | {}\n", line(l, 300)));
    }
    out.push_str(
        "It runs in its own worktree from the parent's branch, in manual mode: its permissions still ask you.",
    );
    out
}

pub fn proposals_table(ps: &[ProposalView]) -> String {
    let mut out = format!("{}{}{}{}{}\n", fit("ID", 38), fit("STATUS", 10), fit("FROM", 7), fit("KIND", 9), "TITLE");
    for p in ps {
        let redacted = if p.redactions > 0 { format!("  ({} redacted)", p.redactions) } else { String::new() };
        out.push_str(&format!(
            "{}{}{}{}{}{redacted}\n",
            fit(&line(&p.id, 37), 38),
            fit(&line(&p.status, 9), 10),
            fit(&line(&p.origin, 6), 7),
            fit(&line(&p.kind, 8), 9),
            line(&p.title, 120)
        ));
    }
    out
}

/// `msg` without the daemon's internal error codes (" (code -32602)"): a person reads the
/// message; `--verbose` keeps the codes.
pub fn strip_codes(msg: &str) -> String {
    const MARK: &str = " (code ";
    let mut out = String::with_capacity(msg.len());
    let mut rest = msg;
    while let Some(i) = rest.find(MARK) {
        let after = &rest[i + MARK.len()..];
        let digits = after.strip_prefix('-').unwrap_or(after);
        let n = digits.bytes().take_while(u8::is_ascii_digit).count();
        let sign = after.len() - digits.len();
        if n > 0 && digits[n..].starts_with(')') {
            out.push_str(&rest[..i]);
            rest = &after[sign + n + 1..];
        } else {
            out.push_str(&rest[..i + MARK.len()]);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Last 8 characters of an id (UUID v7 prefixes are time-based and collide; suffixes do not).
pub fn short(id: &str) -> &str {
    let mut start = id.len().saturating_sub(8);
    while !id.is_char_boundary(start) {
        start += 1;
    }
    &id[start..]
}

/// `s` cut to `width` characters (with `…`) and padded.
pub fn fit(s: &str, width: usize) -> String {
    let n = s.chars().count();
    if n > width {
        let cut: String = s.chars().take(width.saturating_sub(1)).collect();
        format!("{cut}…")
    } else {
        format!("{s}{}", " ".repeat(width - n))
    }
}

pub fn status_label(s: Status) -> &'static str {
    s.as_str()
}

/// The approval mode Mirante runs each agent in (fixed per agent; never a bypass mode).
pub fn mode_label(agent: AgentKind) -> &'static str {
    match agent {
        AgentKind::Claude => "manual",
        AgentKind::Codex => "auto-edits",
    }
}

/// The MODE cell: the mode plus, for Codex, the effective sandbox the agent reported
/// (`auto-edits(net:off)`), so a widened sandbox is visible at a glance.
pub fn mode_cell(v: &TaskView) -> String {
    match &v.sandbox {
        Some(s) => format!("{}({s})", mode_label(v.task.agent)),
        None => mode_label(v.task.agent).to_string(),
    }
}

/// What the mode means, for `mirante show`.
pub fn mode_help(agent: AgentKind) -> &'static str {
    match agent {
        AgentKind::Claude => "Claude asks before every tool that needs permission (--permission-mode manual)",
        AgentKind::Codex => {
            "edits and commands inside the worktree run without asking (sandbox workspace-write); \
             anything beyond it asks you (approvalPolicy on-request, approvalsReviewer user)"
        }
    }
}

fn paint(s: Status, text: &str, color: bool) -> String {
    if !color {
        return text.to_string();
    }
    let code = match s {
        Status::Working => "33",
        Status::NeedsYou => "1;31",
        Status::Idle => "32",
        Status::Ended => "2",
    };
    format!("\x1b[{code}m{text}\x1b[0m")
}

fn note(v: &TaskView) -> String {
    let state = match (v.boot, &v.detail) {
        _ if v.hibernated => Some("hibernated: mirante wake".to_string()),
        _ if v.task.lifecycle == Lifecycle::Archiving => Some("archiving".to_string()),
        (Some(BootState::TrustPrompt), _) => Some("trust prompt: mirante resume / attach".to_string()),
        (Some(BootState::Booting), _) => Some("starting".to_string()),
        (_, Some(d)) => Some(d.clone()),
        _ => None,
    };
    state.into_iter().chain(v.usage.clone()).collect::<Vec<_>>().join(" · ")
}

/// Where a row of `mirante ls` sits.
#[derive(Clone, Copy)]
enum Nest {
    Top,
    /// A fan-out group's task, under the group's line.
    Member,
    /// A thread or spawned child, under its parent.
    Child,
}

/// "thread PR #12 · ", "thread branch x · ", "spawn ": what a child task is, before its title.
fn child_kind_label(v: &TaskView) -> Option<String> {
    use mirante_core::model::ChildKind;
    use mirante_core::threads::LinkKind;
    match v.task.child_kind? {
        ChildKind::Spawn => Some("spawn ".into()),
        ChildKind::Thread => {
            let what = v.thread.as_ref().map(|t| {
                let num = || t.link.reference.rsplit_once('#').map_or(t.link.reference.as_str(), |(_, n)| n);
                match t.link.kind {
                    LinkKind::Pr => format!("PR #{}", line(num(), 20)),
                    LinkKind::Issue => format!("issue #{}", line(num(), 20)),
                    LinkKind::Branch => format!("branch {}", line(&t.link.reference, 60)),
                    LinkKind::Message => "message".to_string(),
                }
            });
            Some(match what {
                Some(w) => format!("thread {w} · "),
                None => "thread ".into(),
            })
        }
    }
}

pub fn tasks_table(tasks: &[TaskView], color: bool) -> String {
    if tasks.is_empty() {
        return "no tasks (mirante new <repo> --agent claude|codex --branch <name> <goal>)\n".into();
    }
    let mode_w = tasks.iter().map(|v| mode_cell(v).chars().count()).max().unwrap_or(0).max(10);
    let mut out = format!(
        "{}  {}  {}  {}  {}  {}  {}  {}  {}\n",
        fit("ID", 8),
        fit("BRANCH", 22),
        fit("AGENT", 6),
        fit("MODE", mode_w),
        fit("STATUS", 9),
        fit("MEM", 11),
        fit("NEEDS", 5),
        fit("Q", 2),
        "TITLE"
    );
    // A fan-out group's tasks follow its header line, indented, where its first task is; a
    // task's threads and spawned children follow it, indented (when it is listed).
    let listed: Vec<&str> = tasks.iter().map(|v| v.task.id.as_str()).collect();
    let under_parent = |v: &TaskView| v.task.parent_id.as_deref().is_some_and(|p| listed.contains(&p));
    let children_of =
        |id: &str| -> Vec<&TaskView> { tasks.iter().filter(|c| c.task.parent_id.as_deref() == Some(id)).collect() };
    let mut rows: Vec<(&TaskView, Nest)> = Vec::new();
    let mut shown: Vec<&str> = Vec::new();
    let mut headers: Vec<(usize, String)> = Vec::new();
    for v in tasks {
        if under_parent(v) {
            continue;
        }
        match &v.group {
            None => {
                rows.push((v, Nest::Top));
                rows.extend(children_of(&v.task.id).into_iter().map(|c| (c, Nest::Child)));
            }
            Some(g) if !shown.contains(&g.id.as_str()) => {
                shown.push(&g.id);
                let members: Vec<&TaskView> = tasks
                    .iter()
                    .filter(|t| t.group.as_ref().is_some_and(|x| x.id == g.id) && !under_parent(t))
                    .collect();
                let kind = match g.kind {
                    mirante_core::model::GroupKind::Compare => "compare",
                    mirante_core::model::GroupKind::Fanout => "fan-out",
                };
                headers.push((
                    rows.len(),
                    format!("group {}  {kind} · {} task(s) · {}\n", short(&g.id), members.len(), line(&g.title, 80)),
                ));
                for m in members {
                    rows.push((m, Nest::Member));
                    rows.extend(children_of(&m.task.id).into_iter().map(|c| (c, Nest::Child)));
                }
            }
            Some(_) => {}
        }
    }
    for (i, (v, nest)) in rows.into_iter().enumerate() {
        if let Some((_, h)) = headers.iter().find(|(at, _)| *at == i) {
            out.push_str(h);
        }
        let needs = if v.needs_you > 0 { v.needs_you.to_string() } else { String::new() };
        let queued = if v.queued > 0 { v.queued.to_string() } else { String::new() };
        let note = note(v);
        let mut title = if note.is_empty() { v.task.title.clone() } else { format!("{}  [{note}]", v.task.title) };
        if let Some(r) = repos_cell(v).or_else(|| in_place_cell(v)) {
            title = format!("{title}  ({r})");
        }
        if let Some(kind) = child_kind_label(v) {
            title = format!("{kind}{title}");
        }
        match nest {
            Nest::Member => title = format!("↳ {title}"),
            Nest::Child => title = format!("  └ {title}"),
            Nest::Top => {}
        }
        out.push_str(&format!(
            "{}  {}  {}  {}  {}  {}  {}  {}  {}\n",
            fit(short(&v.task.id), 8),
            fit(&v.task.branch, 22),
            fit(v.task.agent.as_str(), 6),
            fit(&mode_cell(v), mode_w),
            paint(v.task.status, &fit(status_label(v.task.status), 9), color),
            fit(&v.memory.as_ref().map(mem_cell).unwrap_or_default(), 11),
            fit(&needs, 5),
            fit(&queued, 2),
            title
        ));
    }
    out
}

/// `mirante group`: the shared goal, then each task with its status, diff stat and last
/// answer (agent text: one line, controls stripped).
pub fn group_detail(v: &GroupView) -> String {
    let g = &v.group;
    let mut out = format!("group {}  {}\n", short(&g.id), line(&g.title, 120));
    if g.archived_at.is_some() {
        out.push_str("  archived\n");
    }
    out.push_str(&format!("  goal: {}\n", line(&g.goal, 300)));
    if v.members.is_empty() {
        out.push_str("  no tasks\n");
    }
    for m in &v.members {
        let t = &m.view.task;
        let role = if t.group_role == Some(mirante_core::model::GroupRole::Synth) { " (synthesis)" } else { "" };
        let state = if t.lifecycle == Lifecycle::Archived { "archived" } else { status_label(t.status) };
        let needs = if m.view.needs_you > 0 { format!(" · needs you ({})", m.view.needs_you) } else { String::new() };
        out.push_str(&format!("\n{}  {}  {}  {state}{needs}{role}\n", short(&t.id), t.branch, t.agent.as_str()));
        if let Some(d) = m.diff {
            out.push_str(&format!(
                "  diff: {} file(s) +{} -{}{}\n",
                d.files,
                d.added,
                d.removed,
                if d.untracked > 0 { format!(", {} untracked", d.untracked) } else { String::new() }
            ));
        }
        match &m.last_answer {
            Some(a) => out.push_str(&format!("  answer (agent text): {}\n", line(a, 300))),
            None => out.push_str("  answer: none yet\n"),
        }
    }
    out
}

/// Bytes as "1.5G" / "512M".
pub fn bytes(n: u64) -> String {
    const GIB: u64 = 1 << 30;
    if n >= GIB {
        format!("{:.1}G", n as f64 / GIB as f64)
    } else {
        format!("{}M", n >> 20)
    }
}

/// "1.2G/4.0G", with "!" past the soft share and "!!" past the budget.
pub fn mem_cell(m: &MemView) -> String {
    let mark = match m.state.as_str() {
        "soft" => "!",
        "hard" => "!!",
        _ => "",
    };
    format!("{}/{}{mark}", bytes(m.bytes), bytes(m.budget))
}

/// The `watch` header line about the machine's memory: the level, the room left, swap, and
/// whether the guard pauses new sessions ("pausing: off" is the default: it only advises).
pub fn memory_line(s: &SystemView) -> String {
    let pausing = match s.pausing {
        Some(p) => format!(" · pausing: {}", p.as_str()),
        None => String::new(),
    };
    let paused = if s.paused { " · new sessions and queued messages paused" } else { "" };
    // What the OS calls available when it says (macOS counts the file cache it gives back).
    let (what, n) = match s.available {
        Some(a) => ("available", a),
        None => ("free", s.free),
    };
    format!(
        "memory: {} · {what} {} of {} · swap {}/{}{pausing}{paused}",
        s.level,
        bytes(n),
        bytes(s.total),
        bytes(s.swap_used),
        bytes(s.swap_total)
    )
}

pub fn doctor_report(d: &DoctorReport) -> String {
    let mut out = String::new();
    match &d.memory {
        Some(m) => out.push_str(&format!("{}\n", memory_line(m))),
        None => out.push_str("memory: not sampled yet\n"),
    }
    if !d.agents.is_empty() {
        out.push_str("agents (as the daemon resolves them):\n");
        for a in &d.agents {
            match (&a.path, &a.error) {
                (Some(p), _) => {
                    let from = a.source.as_deref().map(|s| format!("  (from {s})")).unwrap_or_default();
                    out.push_str(&format!("  {}  {p}{from}\n", fit(&a.agent, 6)));
                }
                (None, e) => {
                    out.push_str(&format!("  {}  not found: {}\n", fit(&a.agent, 6), e.as_deref().unwrap_or("?")));
                }
            }
        }
    }
    if d.orphan_processes.is_empty() {
        out.push_str("orphan processes: none\n");
    } else {
        out.push_str("orphan processes (parent gone, inside Mirante's worktrees):\n");
        for o in &d.orphan_processes {
            let cwd = o.cwd.as_deref().unwrap_or("?");
            out.push_str(&format!("  pid {}  cwd {}  {}\n", o.pid, cwd, o.argv));
        }
        out.push_str("kill one (asks first): mirante doctor --kill <pid>\n");
    }
    if d.orphan_worktrees.is_empty() {
        out.push_str("orphan checkouts: none\n");
    } else {
        out.push_str("orphan checkouts (no task owns them; Mirante never deletes them):\n");
        for w in &d.orphan_worktrees {
            out.push_str(&format!("  {w}\n"));
        }
    }
    out
}

pub fn perms_table(perms: &[PermissionView]) -> String {
    if perms.is_empty() {
        return "no pending permission requests\n".into();
    }
    let mut out = format!("{}  {}  {}  {}\n", fit("PERM", 8), fit("TASK", 22), fit("TOOL", 10), "DETAIL");
    for p in perms {
        out.push_str(&format!(
            "{}  {}  {}  {}\n",
            fit(short(&p.request.id), 8),
            fit(&p.branch, 22),
            fit(&p.request.tool, 10),
            match &p.subagent {
                // One of Claude's own agents asked, not the task's main agent.
                Some(a) => format!("{}  (from subagent {a})", p.request.detail.lines().next().unwrap_or("")),
                None => p.request.detail.lines().next().unwrap_or("").to_string(),
            }
        ));
    }
    out.push_str("answer once: mirante allow <perm> | mirante deny <perm>\n");
    out
}

/// A workspace task's folder and repos, e.g. "acme: web-shop, api-gateway"; `None` for a
/// single-repo task.
pub fn repos_cell(v: &TaskView) -> Option<String> {
    if v.repos.is_empty() {
        return None;
    }
    let group = v.task.group_path.as_deref().map(|g| g.rsplit('/').next().unwrap_or(g)).unwrap_or("");
    let names: Vec<&str> = v.repos.iter().map(|r| r.name.as_str()).collect();
    Some(line(&format!("{group}: {}", names.join(", ")), 200))
}

/// An in-place task's checkout, e.g. "in place · web-shop", and whether it left the task's
/// branch; `None` for a task in its own worktree.
pub fn in_place_cell(v: &TaskView) -> Option<String> {
    if v.task.placement != mirante_core::model::Placement::InPlace {
        return None;
    }
    let path = v.task.worktree_path.trim_end_matches('/');
    let mut cell = format!("in place · {}", path.rsplit('/').next().unwrap_or(path));
    if v.checkout_moved {
        cell.push_str(" · checkout moved to another branch");
    }
    Some(line(&cell, 200))
}

pub fn task_detail(v: &TaskView, perms: &[PermissionRequest]) -> String {
    let t = &v.task;
    let mut out = format!(
        "{}  {}\n  id:        {}\n  agent:     {}\n  status:    {}{}\n  lifecycle: {}\n  branch:    {}\n  worktree:  {}\n  repo:      {}\n  goal:      {}\n",
        short(&t.id),
        t.title,
        t.id,
        t.agent.as_str(),
        t.status.as_str(),
        if note(v).is_empty() { String::new() } else { format!(" [{}]", note(v)) },
        t.lifecycle.as_str(),
        t.branch,
        t.worktree_path,
        t.repo_path,
        t.goal.lines().next().unwrap_or("")
    );
    if let Some(ws) = &t.workspace_path {
        out.push_str(&format!("  workspace: {ws} (the agent runs here)\n"));
        for r in &v.repos {
            out.push_str(&format!("    {}: {} (from {})\n", line(&r.name, 80), r.worktree_path, r.repo_path));
        }
    }
    out.push_str(&format!("  mode:      {} ({})\n", mode_label(t.agent), mode_help(t.agent)));
    if let Some(sb) = &v.sandbox {
        out.push_str(&format!("  sandbox:   {sb} (effective, as the agent reported it)\n"));
    }
    out.push_str(&format!("  live:      {}  queued: {}\n", v.live, v.queued));
    for p in perms {
        out.push_str(&format!("  needs you: {} {} {}\n", short(&p.id), p.tool, p.detail));
    }
    out
}

/// Every line of `body`, indented and cleaned for the terminal, none cut: a person accepts
/// (or retires, rescopes…) exactly the text shown, and skills are capped at 128 KiB anyway.
fn body_lines(out: &mut String, body: &str) {
    for l in body.lines() {
        out.push_str(&format!("  | {}\n", line(l, usize::MAX)));
    }
}

/// The tenant `skills learn|mine` act on: the pinned one, else the live one.
pub fn origin_tenant(o: &RepoOrigin) -> &str {
    o.pinned_tenant.as_deref().unwrap_or(&o.live_tenant)
}

/// Why `skills learn|mine` must not act on this checkout's origin: its live
/// `remote.origin.url` is not the origin Mirante pinned (an agent can run `git remote
/// set-url`).
pub fn origin_mismatch(o: &RepoOrigin) -> Option<String> {
    let pinned = o.pinned.as_deref()?;
    (pinned != o.live).then(|| {
        format!(
            "this checkout's remote.origin.url now reads {}, but Mirante pinned {pinned} for it: confirm the change \
in the cockpit (a task's Skills chip) or set the remote back; nothing was changed",
            line(&o.live, 200)
        )
    })
}

/// `mirante skills tenant` (and the head of `learn`'s prompt): the origin, whether it is
/// pinned, a warning when the live remote differs, and the tenant's state and counts.
pub fn origin_summary(o: &RepoOrigin, t: Option<&TenantView>) -> String {
    let mut out = match &o.pinned {
        Some(p) => format!("origin  {} (pinned)\n", line(p, 200)),
        None => format!(
            "origin  {} (not pinned yet: read from remote.origin.url as it is now; a person's first task here pins it)\n",
            line(&o.live, 200)
        ),
    };
    if o.pinned.as_deref().is_some_and(|p| p != o.live) {
        out.push_str(&format!(
            "        WARNING: remote.origin.url now reads {}; Mirante keeps the pinned origin until a person confirms \
the change\n",
            line(&o.live, 200)
        ));
    }
    let learning = if t.is_some_and(|t| t.learning) { "learning on" } else { "learning off" };
    let (tasks, skills) = t.map_or((0, 0), |t| (t.tasks, t.skills));
    out.push_str(&format!("tenant  {}  ({learning}; {tasks} tasks, {skills} skills)\n", line(origin_tenant(o), 200)));
    if tasks == 0 {
        out.push_str("        WARNING: this client has no tasks in Mirante yet\n");
    }
    out
}

/// `mirante skills ls`: one skill per line, with its verification and 30-day usage.
pub fn skills_table(skills: &[SkillSummary]) -> String {
    let mut out = format!(
        "{}{}{}{}{}{}{}\n",
        fit("NAME", 26),
        fit("VER", 5),
        fit("SCOPE", 36),
        fit("ACTIVATION", 11),
        fit("STATUS", 9),
        fit("CHECK", 10),
        "INJECTED/USED 30d"
    );
    for k in skills {
        out.push_str(&format!(
            "{}{}{}{}{}{}{}/{}\n",
            fit(&line(&k.name, 64), 26),
            fit(&format!("v{}", k.version), 5),
            fit(&line(&k.scope, 200), 36),
            fit(&line(&k.activation, 20), 11),
            fit(&line(&k.status, 20), 9),
            fit(if k.verified { "verified" } else { "MODIFIED" }, 10),
            k.injected_30d,
            k.used_30d
        ));
    }
    out
}

/// `mirante skills show`: the summary, its verification, `SKILL.md` and bundled files.
pub fn skill_view(v: &SkillView) -> String {
    let k = &v.summary;
    let mut out = format!(
        "{} v{} (current v{}, {})\n  scope: {}\n  activation: {}\n  description: {}\n",
        line(&k.name, 64),
        v.shown_version,
        k.version,
        line(&k.status, 20),
        line(&k.scope, 200),
        line(&k.activation, 20),
        line(&k.description, 1024)
    );
    match (&k.reason, k.verified) {
        (Some(r), _) => out.push_str(&format!("  NOT VERIFIED: {} (never injected until re-reviewed)\n", line(r, 300))),
        (None, true) => out.push_str("  verified: signed, and the version a person accepted\n"),
        (None, false) => out.push_str("  NOT VERIFIED\n"),
    }
    let versions: Vec<String> = v.versions.iter().map(u32::to_string).collect();
    out.push_str(&format!("  versions: {}\n", versions.join(", ")));
    out.push_str(&format!("  used in the last 30 days: injected {}, used {}\n", k.injected_30d, k.used_30d));
    for w in &v.warnings {
        out.push_str(&format!("  warning: {}\n", line(w, 300)));
    }
    if !v.skill_md.is_empty() {
        out.push('\n');
        body_lines(&mut out, &v.skill_md);
    }
    for f in &v.files {
        out.push_str(&format!("\n  file {}:\n", line(&f.path, 200)));
        body_lines(&mut out, &f.text);
    }
    out
}

/// `mirante skills proposals`: one proposal per line, with its lint errors counted.
pub fn skill_proposals_table(ps: &[SkillProposalView]) -> String {
    let mut out = format!(
        "{}{}{}{}{}{}{}\n",
        fit("ID", 38),
        fit("STATUS", 10),
        fit("FROM", 7),
        fit("KIND", 5),
        fit("NAME", 26),
        fit("SCOPE", 36),
        "LINT"
    );
    for v in ps {
        let p = &v.proposal;
        let errors = p.lint.iter().filter(|f| f.severity == mirante_core::skills::lint::Severity::Error).count();
        let lint = if errors > 0 { format!("{errors} error(s)") } else { "ok".to_string() };
        out.push_str(&format!(
            "{}{}{}{}{}{}{lint}\n",
            fit(&line(&p.id, 37), 38),
            fit(&line(&p.status, 9), 10),
            fit(&line(&p.origin, 6), 7),
            fit(&line(&p.kind, 4), 5),
            fit(&line(&p.name, 64), 26),
            fit(&line(&p.scope, 200), 36),
        ));
    }
    out
}

/// A skill proposal as a person reviews it: who proposed it, where it applies, its text,
/// lint findings, evidence and warnings. Everything in it may come from an agent: cleaned.
pub fn skill_proposal(v: &SkillProposalView, scope: Option<&str>, activation: Option<&str>) -> String {
    let p = &v.proposal;
    let mut out = format!(
        "Skill proposal {} ({}, {} from {}, tenant {})\n  name: {}\n  description: {}\n",
        line(&p.id, 64),
        line(&p.status, 20),
        line(&p.kind, 20),
        line(&p.origin, 20),
        line(&p.tenant, 200),
        line(&p.name, 64),
        line(&p.description, 1024)
    );
    match scope {
        Some(s) => out.push_str(&format!("  scope: {} (was {})\n", line(s, 200), line(&p.scope, 200))),
        None => out.push_str(&format!("  scope: {}\n", line(&p.scope, 200))),
    }
    match activation {
        Some(a) => out.push_str(&format!("  activation: {} (was {})\n", line(a, 20), line(&p.activation, 20))),
        None => out.push_str(&format!("  activation: {}\n", line(&p.activation, 20))),
    }
    if p.redactions > 0 {
        out.push_str(&format!("  redactions: {} secret(s) masked\n", p.redactions));
    }
    for w in &v.warnings {
        out.push_str(&format!("  warning: {}\n", line(w, 300)));
    }
    for f in &p.lint {
        out.push_str(&format!("  lint: {}\n", crate::skilllint::finding_line(f)));
    }
    for e in p.evidence.iter().take(5) {
        out.push_str(&format!("  seen in task {}: {}\n", line(short(&e.task), 8), line(&e.text, 200)));
    }
    out.push('\n');
    body_lines(&mut out, &p.body);
    for f in &p.files {
        out.push_str(&format!("\n  file {}:\n", line(&f.path, 200)));
        body_lines(&mut out, &f.text);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_codes_are_stripped_and_nothing_else() {
        assert_eq!(strip_codes("no task feat (code 4)"), "no task feat");
        assert_eq!(strip_codes("bad (code -32602)\nmore (code 7) end"), "bad\nmore end");
        assert_eq!(strip_codes("see (code review) (code x)"), "see (code review) (code x)");
        assert_eq!(strip_codes("plain"), "plain");
    }
    use mirante_core::model::{PermissionStatus, Task};

    fn summary(slug: &str, state: &str, reviewed: bool) -> serde_json::Value {
        serde_json::json!({"slug": slug, "title": "Spool <b>\u{1b}[2J", "kind": "gotcha", "status": "active",
            "state": state, "reviewed": reviewed, "anchors": [{"path": "src/a.rs", "symbol": "spool", "start": 1,
            "end": 3, "commit": "50ea8cc255941e739b13cdbe2c937abca0319834", "state": "relocated",
            "reason": null, "now_start": 4, "now_end": 6}]})
    }

    #[test]
    fn check_lines_name_state_slug_and_lines() {
        assert_eq!(check_line("stale", "hook-spool", "src/a.rs", 1, 2, None), "stale  hook-spool  src/a.rs:1-2");
        assert_eq!(
            check_line("stale", "a", "b.rs", 3, 4, Some("text changed\u{1b}[2J")),
            "stale  a  b.rs:3-4  text changed[2J"
        );
        let a: AnchorView = serde_json::from_value(summary("a", "fresh", true)["anchors"][0].clone()).unwrap();
        assert_eq!(anchor_reason(&a).as_deref(), Some("now at lines 4-6"));
    }

    #[test]
    fn notes_and_one_note_render_without_terminal_controls() {
        let n: NoteSummary = serde_json::from_value(summary("hook-spool", "stale", false)).unwrap();
        let t = notes_table(&[n]);
        assert!(t.starts_with("STATE"), "{t}");
        let row = t.lines().nth(1).unwrap();
        assert!(row.starts_with("stale") && row.contains("unreviewed") && row.contains("hook-spool"), "{row}");
        assert!(row.contains("Spool <b>[2J") && !t.contains('\u{1b}'), "{row}");
        let mut v = summary("hook-spool", "fresh", true);
        let extra = serde_json::json!({"body": "one\n\u{1b}]0;x\u{7}two", "links": ["b"], "backlinks": [],
            "content_hash": "h", "source": "cli", "path": "/r/.mirante/memory/hook-spool.md"});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let full = note_view(&serde_json::from_value(v).unwrap());
        assert!(full.contains("cites: src/a.rs:1-3 (spool) @ 50ea8cc  relocated: now at lines 4-6"), "{full}");
        assert!(full.contains("links: [[b]]") && full.contains("  | one") && !full.contains('\u{1b}'), "{full}");
    }

    #[test]
    fn a_proposal_prompt_shows_what_is_decided_without_terminal_controls() {
        let p: ProposalView = serde_json::from_value(serde_json::json!({
            "id": "0193b7c2-5f1e-7c3a-9a10-3f2b8d1e4c55", "repo": "/r", "task_id": null, "origin": "agent",
            "title": "Use <b>\u{1b}[2J", "kind": "gotcha", "body": "line one\n\u{1b}]0;pwned\u{7}two\n",
            "anchors": [{"path": "src/a.rs", "start": 1, "end": 3,
                "commit": "50ea8cc255941e739b13cdbe2c937abca0319834", "fingerprint": "0123456789abcdef"}],
            "redactions": 2, "status": "pending", "slug": null, "decision_note": "",
            "created_at": 1, "decided_at": null
        }))
        .unwrap();
        let s = proposal(&p, Some("Better"));
        assert!(!s.contains('\u{1b}') && !s.contains('\u{7}'), "{s:?}");
        assert!(s.contains("title: Use <b>[2J") && s.contains("new title: Better"), "{s}");
        assert!(s.contains("redactions: 2") && s.contains("cites: src/a.rs:1-3 @ 50ea8cc"), "{s}");
        assert!(s.contains("  | line one\n  | ]0;pwnedtwo\n"), "{s}");
    }

    fn view(status: Status, needs: usize, detail: Option<&str>) -> TaskView {
        TaskView {
            task: Task {
                id: "0190aaaa-bbbb-7ccc-8ddd-eeee12345678".into(),
                title: "Fix the login".into(),
                repo_path: "/r".into(),
                worktree_path: "/w".into(),
                branch: "feat/login".into(),
                agent: AgentKind::Claude,
                goal: "fix it".into(),
                notes: String::new(),
                lifecycle: Lifecycle::Active,
                status,
                created_at: 0,
                updated_at: 0,
                workspace_path: None,
                group_path: None,
                group_id: None,
                group_role: None,
                parent_id: None,
                child_kind: None,
                placement: Default::default(),
                base_ref: None,
                start_head: None,
            },
            live: true,
            boot: Some(BootState::Ready),
            needs_you: needs,
            queued: 0,
            detail: detail.map(String::from),
            usage: None,
            sandbox: None,
            memory: None,
            hibernated: false,
            permission_mode: None,
            origin: None,
            repos: Vec::new(),
            group: None,
            thread: None,
            orchestration: false,
            orchestrator_live: None,
            spawn_pending: 0,
            checkout_moved: false,
        }
    }

    #[test]
    fn a_task_across_repos_shows_its_folder_and_repos() {
        let mut v = view(Status::Working, 0, None);
        assert_eq!(repos_cell(&v), None);
        v.task.group_path = Some("/src/acme".into());
        v.task.workspace_path = Some("/m/worktrees/_workspaces/login".into());
        v.repos = ["web-shop", "api-gateway"]
            .iter()
            .map(|n| mirante_core::model::TaskRepo {
                name: n.to_string(),
                repo_path: format!("/src/acme/{n}"),
                worktree_path: format!("/m/worktrees/_workspaces/login/{n}"),
                branch: "mirante/login".into(),
                created_branch: true,
                head: String::new(),
            })
            .collect();
        assert!(tasks_table(&[v.clone()], false).contains("Fix the login  (acme: web-shop, api-gateway)"));
        let d = task_detail(&v, &[]);
        assert!(d.contains("workspace: /m/worktrees/_workspaces/login (the agent runs here)"), "{d}");
        assert!(
            d.contains("    api-gateway: /m/worktrees/_workspaces/login/api-gateway (from /src/acme/api-gateway)"),
            "{d}"
        );
    }

    /// Dogfood finding 3: a parent's threads and spawned children sit under it.
    #[test]
    fn threads_and_spawned_children_sit_under_their_parent() {
        use mirante_core::model::ChildKind;
        use mirante_core::threads::{LinkKind, ThreadLink};
        let parent = view(Status::Idle, 0, None);
        let pid = parent.task.id.clone();
        let mut other = view(Status::Idle, 0, None);
        other.task.id = "0190aaaa-bbbb-7ccc-8ddd-000000000009".into();
        other.task.branch = "a/other".into();
        other.task.title = "Other".into();
        let mut th = view(Status::Working, 0, None);
        th.task.id = "0190aaaa-bbbb-7ccc-8ddd-000000000001".into();
        th.task.branch = "feat/login--1-review".into();
        th.task.title = "Review it".into();
        th.task.parent_id = Some(pid.clone());
        th.task.child_kind = Some(ChildKind::Thread);
        th.thread = Some(mirante_ipc::types::ThreadView {
            link: ThreadLink { kind: LinkKind::Pr, reference: "acme/api#12".into(), url: None, title: None },
            notes_hash: String::new(),
            delivered: true,
            summary: None,
            summary_at: None,
            summary_by: None,
        });
        let mut sp = view(Status::Idle, 0, None);
        sp.task.id = "0190aaaa-bbbb-7ccc-8ddd-000000000002".into();
        sp.task.branch = "feat/login--2-tests".into();
        sp.task.title = "Split the tests".into();
        sp.task.parent_id = Some(pid.clone());
        sp.task.child_kind = Some(ChildKind::Spawn);
        // Listed flat (as the daemon does, by branch): the children move under the parent.
        let t = tasks_table(&[other.clone(), parent.clone(), th.clone(), sp.clone()], false);
        let rows: Vec<&str> = t.lines().skip(1).collect();
        assert_eq!(rows.len(), 4, "{t}");
        assert!(rows[0].contains("00000009") && rows[0].ends_with("Other"), "{t}");
        assert!(rows[1].contains("12345678") && rows[1].ends_with("Fix the login"), "{t}");
        assert!(rows[2].contains("00000001") && rows[2].ends_with("  └ thread PR #12 · Review it"), "{t}");
        assert!(rows[3].contains("00000002") && rows[3].ends_with("  └ spawn Split the tests"), "{t}");
        // A child whose parent is not listed (archived) stays a row of its own.
        let t = tasks_table(&[other, th], false);
        assert!(t.lines().nth(2).unwrap().ends_with("thread PR #12 · Review it"), "{t}");
        assert!(!t.contains('└'), "{t}");
    }

    #[test]
    fn short_ids_are_the_unique_suffix() {
        assert_eq!(short("0190aaaa-bbbb-7ccc-8ddd-eeee12345678"), "12345678");
        assert_eq!(short("abc"), "abc");
    }

    #[test]
    fn fit_truncates_and_pads_by_characters() {
        assert_eq!(fit("ação", 6), "ação  ");
        assert_eq!(fit("abcdefgh", 5), "abcd…");
    }

    #[test]
    fn table_shows_status_needs_and_detail() {
        let t = tasks_table(
            &[view(Status::NeedsYou, 2, None), view(Status::Working, 0, Some("turn done, 1 command still finishing"))],
            false,
        );
        let lines: Vec<&str> = t.lines().collect();
        assert!(lines[0].starts_with("ID"));
        assert!(lines[1].contains("12345678") && lines[1].contains("needs_you") && lines[1].contains(" 2 "));
        assert!(lines[2].contains("[turn done, 1 command still finishing]"));
        assert!(lines[0].contains("MODE") && lines[1].contains("manual"));
        assert!(!t.contains('\x1b'));
        assert!(tasks_table(&[view(Status::Idle, 0, None)], true).contains("\x1b[32m"));
    }

    #[test]
    fn an_in_place_row_says_so_and_names_a_moved_checkout() {
        let mut v = view(Status::Idle, 0, None);
        v.task.placement = mirante_core::model::Placement::InPlace;
        v.task.worktree_path = "/Users/p/src/web-shop".into();
        let t = tasks_table(&[v.clone()], false);
        assert!(t.contains("Fix the login  (in place · web-shop)"), "{t}");
        v.checkout_moved = true;
        let t = tasks_table(&[v], false);
        assert!(t.contains("(in place · web-shop · checkout moved to another branch)"), "{t}");
        assert!(!tasks_table(&[view(Status::Idle, 0, None)], false).contains("in place"));
    }

    #[test]
    fn codex_rows_show_the_auto_edits_mode_and_usage() {
        let mut v = view(Status::Working, 0, Some("turn done, 1 command still finishing"));
        v.task.agent = AgentKind::Codex;
        v.usage = Some("5h 42% · 31k tokens".into());
        let t = tasks_table(&[v.clone()], false);
        assert!(t.contains("auto-edits"), "{t}");
        assert!(t.contains("[turn done, 1 command still finishing · 5h 42% · 31k tokens]"), "{t}");
        assert!(task_detail(&v, &[]).contains("mode:      auto-edits (edits and commands inside the worktree"));
        v.task.lifecycle = Lifecycle::Archiving;
        assert!(tasks_table(&[v], false).contains("[archiving · 5h 42% · 31k tokens]"));
    }

    #[test]
    fn codex_rows_show_the_effective_sandbox_in_the_mode() {
        let mut v = view(Status::Idle, 0, None);
        v.task.agent = AgentKind::Codex;
        v.sandbox = Some("net:off".into());
        let t = tasks_table(&[v.clone()], false);
        assert!(t.lines().nth(1).unwrap().contains("auto-edits(net:off)"), "{t}");
        v.sandbox = Some("net:on, +1 granted root".into());
        assert!(task_detail(&v, &[]).contains("sandbox:   net:on, +1 granted root"), "{}", task_detail(&v, &[]));
        // Columns stay aligned whatever the mode text.
        let rows = tasks_table(&[v, view(Status::Idle, 0, None)], false);
        let starts: Vec<usize> = rows.lines().map(|l| l.find("idle").unwrap_or(0)).skip(1).collect();
        assert_eq!(starts[0], starts[1], "{rows}");
    }

    #[test]
    fn memory_shows_per_task_in_watch_and_in_doctor() {
        let mut v = view(Status::Idle, 0, None);
        v.memory = Some(MemView { bytes: 3 << 30, peak: 3 << 30, budget: 4 << 30, state: "soft".into() });
        let t = tasks_table(&[v.clone()], false);
        assert!(t.lines().next().unwrap().contains("MEM") && t.contains("3.0G/4.0G!"), "{t}");
        v.memory = None;
        v.hibernated = true;
        v.live = false;
        assert!(tasks_table(&[v], false).contains("[hibernated: mirante wake]"));
        let s = SystemView {
            level: "elevated".into(),
            total: 16 << 30,
            free: 512 << 20,
            available: None,
            swap_used: 9 << 30,
            swap_total: 10 << 30,
            paused: true,
            kernel_level: None,
            kernel_source: None,
            pausing: None,
        };
        assert_eq!(
            memory_line(&s),
            "memory: elevated · free 512M of 16.0G · swap 9.0G/10.0G · new sessions and queued messages paused"
        );
        // The default: advisory, said so.
        let advisory = SystemView { paused: false, pausing: Some(mirante_ipc::types::PausePolicy::Off), ..s.clone() };
        assert_eq!(memory_line(&advisory), "memory: elevated · free 512M of 16.0G · swap 9.0G/10.0G · pausing: off");
        let set = SystemView { pausing: Some(mirante_ipc::types::PausePolicy::Elevated), ..s.clone() };
        assert!(
            memory_line(&set).ends_with("· pausing: elevated · new sessions and queued messages paused"),
            "{}",
            memory_line(&set)
        );
        let mac = SystemView { available: Some(7 << 30), ..s.clone() };
        assert!(memory_line(&mac).starts_with("memory: elevated · available 7.0G of 16.0G"), "{}", memory_line(&mac));
        let d = DoctorReport {
            orphan_processes: vec![mirante_ipc::types::OrphanView {
                pid: 4242,
                start: 1,
                cwd: Some("/w/app/feat".into()),
                argv: "node server.js".into(),
            }],
            orphan_worktrees: vec![],
            memory: Some(s),
            agents: vec![],
        };
        let r = doctor_report(&d);
        assert!(r.contains("pid 4242  cwd /w/app/feat  node server.js") && r.contains("mirante doctor --kill <pid>"));
        assert!(r.contains("orphan checkouts: none"));
    }

    #[test]
    fn doctor_says_which_agent_binaries_the_daemon_found_and_where() {
        use mirante_ipc::types::AgentBinView;
        let d = DoctorReport {
            orphan_processes: vec![],
            orphan_worktrees: vec![],
            memory: None,
            agents: vec![
                AgentBinView {
                    agent: "claude".into(),
                    path: Some("/Users/me/.local/bin/claude".into()),
                    source: Some("well-known directory".into()),
                    error: None,
                },
                AgentBinView {
                    agent: "codex".into(),
                    path: None,
                    source: None,
                    error: Some("no codex in PATH=/usr/bin".into()),
                },
            ],
        };
        let r = doctor_report(&d);
        assert!(r.contains("agents (as the daemon resolves them):\n"), "{r}");
        assert!(r.contains("  claude  /Users/me/.local/bin/claude  (from well-known directory)\n"), "{r}");
        assert!(r.contains("  codex   not found: no codex in PATH=/usr/bin\n"), "{r}");
        let old = DoctorReport { agents: vec![], ..d };
        assert!(!doctor_report(&old).contains("agents"));
    }

    #[test]
    fn perms_table_says_how_to_answer() {
        let p = PermissionView {
            request: PermissionRequest {
                id: "p-0000-abcdef12".into(),
                task_id: "t".into(),
                session_id: "s".into(),
                tool: "Bash".into(),
                detail: "rm -rf build\nsecond line".into(),
                status: PermissionStatus::Pending,
                created_at: 0,
                answered_at: None,
            },
            task_title: "T".into(),
            branch: "feat".into(),
            subagent: None,
        };
        let from = PermissionView { subagent: Some("Explore".into()), ..p.clone() };
        assert!(perms_table(&[from]).contains("rm -rf build  (from subagent Explore)"));
        let t = perms_table(&[p]);
        assert!(t.contains("abcdef12") && t.contains("rm -rf build") && !t.contains("second line"));
        assert!(t.contains("mirante allow <perm>"));
        assert_eq!(perms_table(&[]), "no pending permission requests\n");
    }
    #[test]
    fn a_skill_proposal_card_cleans_what_an_agent_wrote() {
        let v: SkillProposalView = serde_json::from_value(serde_json::json!({
            "id": "sp-1", "origin": "agent", "task_id": "t1", "tenant": "github.com/acme", "kind": "new",
            "name": "x", "base_hash": null, "scope": "repo:github.com/acme/app", "activation": "always",
            "description": "d\u{1b}[2J", "body": "line one\n\u{1b}]0;title\u{7}two\u{202e}\n",
            "files": [], "evidence": [], "fingerprint": null,
            "lint": [{"rule": "injection", "severity": "error", "file": "SKILL.md", "line": 2, "message": "m"}],
            "redactions": 1, "status": "pending", "version": null, "decision_note": "", "created_at": 0,
            "decided_at": null, "warnings": ["learned in github.com/acme"]
        }))
        .unwrap();
        let card = skill_proposal(&v, Some("personal"), None);
        assert!(!card.contains('\u{1b}') && !card.contains('\u{7}') && !card.contains('\u{202e}'), "{card:?}");
        assert!(card.contains("scope: personal (was repo:github.com/acme/app)"), "{card}");
        assert!(card.contains("lint: injection (error) SKILL.md:2: m"), "{card}");
        assert!(card.contains("warning: learned in github.com/acme") && card.contains("1 secret(s) masked"), "{card}");
        assert!(card.contains("  | line one\n"), "{card}");
        let table = skill_proposals_table(&[v]);
        assert!(table.contains("1 error(s)") && table.contains("agent"), "{table}");
    }

    #[test]
    fn origin_summary_says_pinned_or_not_warns_on_a_moved_remote_and_counts() {
        let o = |pinned: Option<&str>, live: &str| RepoOrigin {
            live: live.into(),
            live_tenant: live.rsplit_once('/').unwrap().0.into(),
            pinned: pinned.map(str::to_string),
            pinned_tenant: pinned.map(|p| p.rsplit_once('/').unwrap().0.to_string()),
        };
        let t = TenantView { tenant: "github.com/acme".into(), learning: true, tasks: 2, skills: 1 };
        let same = o(Some("github.com/acme/app"), "github.com/acme/app");
        assert_eq!(
            origin_summary(&same, Some(&t)),
            "origin  github.com/acme/app (pinned)\ntenant  github.com/acme  (learning on; 2 tasks, 1 skills)\n"
        );
        assert_eq!(origin_mismatch(&same), None);
        let moved = o(Some("github.com/acme/app"), "github.com/evil/x");
        let s = origin_summary(&moved, Some(&t));
        assert!(s.contains("WARNING: remote.origin.url now reads github.com/evil/x"), "{s}");
        assert_eq!(origin_tenant(&moved), "github.com/acme");
        let why = origin_mismatch(&moved).unwrap();
        assert!(why.contains("github.com/evil/x") && why.contains("pinned github.com/acme/app"), "{why}");
        let fresh = o(None, "github.com/new/y");
        let s = origin_summary(&fresh, None);
        assert!(s.contains("not pinned yet") && s.contains("(learning off; 0 tasks, 0 skills)"), "{s}");
        assert!(s.contains("WARNING: this client has no tasks"), "{s}");
        assert_eq!((origin_tenant(&fresh), origin_mismatch(&fresh)), ("github.com/new", None));
    }

    /// Accept approves what the card shows: every line of the body, every char of a long
    /// line, and the full text of every bundled file (cleaned, never cut).
    #[test]
    fn a_skill_proposal_card_and_skill_view_show_everything_accept_approves() {
        let mut body: String = (1..=72).map(|i| format!("line {i}\n")).collect();
        let long = format!("start {} end-of-long-line", "x".repeat(400));
        body.push_str(&long);
        let file_text: String = (1..=50).map(|i| format!("ref {i}\n")).collect::<String>() + "\u{1b}[2Jlast ref";
        let v: SkillProposalView = serde_json::from_value(serde_json::json!({
            "id": "sp-1", "origin": "agent", "task_id": "t1", "tenant": "github.com/acme", "kind": "new",
            "name": "x", "base_hash": null, "scope": "repo:github.com/acme/app", "activation": "always",
            "description": "d", "body": body,
            "files": [{"path": "reference/notes.md", "text": file_text}], "evidence": [], "fingerprint": null,
            "lint": [], "redactions": 0, "status": "pending", "version": null, "decision_note": "",
            "created_at": 0, "decided_at": null, "warnings": []
        }))
        .unwrap();
        let card = skill_proposal(&v, None, None);
        assert!(card.contains("  | line 61\n") && card.contains("  | line 72\n"), "{card}");
        assert!(card.contains(&long), "the 400-char line is cut: {card}");
        assert!(card.contains("file reference/notes.md") && card.contains("  | ref 50\n"), "{card}");
        assert!(card.contains("[2Jlast ref") && !card.contains('\u{1b}'), "{card:?}");
        assert!(!card.contains('…'), "{card}");

        let s: SkillView = serde_json::from_value(serde_json::json!({
            "name": "x", "version": 1, "scope": "personal", "activation": "always",
            "status": "active", "description": "d", "verified": true, "reason": null,
            "manifest_hash": "h", "injected_30d": 0, "used_30d": 0, "updated_at": 0,
            "shown_version": 1, "manifest": null,
            "skill_md": (1..=250).map(|i| format!("md {i}\n")).collect::<String>() + &long,
            "files": [{"path": "reference/notes.md", "text": file_text}],
            "versions": [1], "warnings": []
        }))
        .unwrap();
        let shown = skill_view(&s);
        assert!(shown.contains("  | md 250\n") && shown.contains(&long), "{shown}");
        assert!(shown.contains("  | ref 50\n") && shown.contains("last ref") && !shown.contains('…'), "{shown}");
    }
}
