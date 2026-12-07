import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";
import { type DaemonStatus, RpcCode, type TaskDiff } from "../lib/protocol";
import { GROUPS_KEY, HIDDEN_KEY, loadRegistry, type Registry, REPOS_KEY } from "../lib/repos";
import { AGENT_KEY } from "./DispatchComposer";
import { ev, task } from "../test/fixtures";
import { makeEnv, renderWith, rpcError } from "../test/env";

/** Calls other than the rail's repo-memory, skills and helper-program (device.tools) reads,
 * and the composer's checkout-state read (repo.state). */
const sent = (h: ReturnType<typeof makeEnv>) =>
  h.calls.filter(([m]) => !m.startsWith("dna.") && !m.startsWith("skill.") && m !== "device.tools" && m !== "repo.state");
import { projects } from "../store/select";
import { Home } from "./Home";

const diff: TaskDiff = {
  base: "main",
  merge_base: "abc12345ff",
  files: [{ path: "src/a.ts", added: 10, removed: 2 }],
  untracked: ["notes.md"],
  patch: "+x",
  truncated: false,
  compare_url: "https://github.com/acme/shop/compare/main...feat/b?expand=1",
  pushed: true,
};

type Opened = [string, string | undefined][];

function Harness({
  env,
  status = null,
  opened = [],
  registry = ["/repos/shop"],
  onSkills,
}: {
  env: ReturnType<typeof makeEnv>["env"];
  status?: DaemonStatus | null;
  opened?: Opened;
  registry?: string[];
  onSkills?(): void;
}) {
  const [draft, setDraft] = useState("");
  const [reg, setReg] = useState<Registry>(() => ({ ...loadRegistry(env.storage), repos: registry }));
  return (
    <Home
      projects={projects(env.cockpit.getState(), reg.repos, { hidden: reg.hidden, groups: reg.groups })}
      registry={reg}
      project="/repos/shop"
      onProject={() => {}}
      onReposChanged={setReg}
      onOpen={(id, tab) => opened.push([id, tab])}
      onSkills={onSkills}
      status={status}
      draft={draft}
      onDraft={setDraft}
    />
  );
}

function setup(
  answers = {},
  tasks = [task("a", { status: "working" })],
  events = [] as ReturnType<typeof ev>[],
  status: DaemonStatus | null = null,
  registry = ["/repos/shop"],
) {
  const h = makeEnv(answers);
  h.load(tasks, events);
  h.env.storage.setItem(REPOS_KEY, JSON.stringify(registry));
  const opened: Opened = [];
  renderWith(h.env, <Harness env={h.env} status={status} opened={opened} registry={registry} />);
  return { ...h, opened };
}

/** Picks an agent in the form's Agent menu. */
async function chooseAgent(label: "Claude" | "Codex") {
  await userEvent.click(screen.getByRole("button", { name: /^Agent:/ }));
  await userEvent.click(within(screen.getByRole("group", { name: "Agents" })).getByRole("button", { name: new RegExp(`^${label}`) }));
}

/** The form's repository chip, and the picker's options as shown. */
const repoChip = () => screen.getByRole("button", { name: /^Repository/ });
const projectOptions = () => within(screen.getByRole("listbox", { name: "Projects" })).getAllByRole("option").map((o) => o.textContent?.replace(/^[▾▸✓]?\s*/, "").trim());

/** The agent the form's Agent menu shows. */
const agentShown = () => screen.getByRole("button", { name: /^Agent:/ }).getAttribute("aria-label")?.replace(/^Agent: /, "");

/** Unfolds the rail's Sessions settings (folded by default). */
const openSessions = () => userEvent.click(screen.getByRole("button", { name: /^Sessions/ }));

const daemonStatus = (claude_inline_answers: boolean): DaemonStatus => ({
  pid: 1,
  boot_id: "b1",
  version: "0.1.0",
  live_sessions: 1,
  claude_inline_answers,
});

describe("Home (V3 group chat)", () => {
  it("every card and row has its Delete task; deleting asks first, then the task leaves Home", async () => {
    const h = setup({ "task.archive": (p: Record<string, unknown>) => task(String(p.task), { lifecycle: "archived", live: false }) }, [
      task("a", { status: "working" }),
      task("b", { status: "needs_you", needs_you: 1 }),
    ]);
    const card = screen.getByRole("article", { name: /feat\/b/ });
    expect(within(screen.getByRole("article", { name: /feat\/a/ })).getByRole("button", { name: "Delete task goal of a" })).toBeInTheDocument();
    await userEvent.click(within(card).getByRole("button", { name: "Delete task goal of b" }));
    const box = screen.getByRole("alertdialog", { name: "Delete task?" });
    expect(box).toHaveTextContent("“goal of b” is removed from Mirante");
    await userEvent.click(within(box).getByRole("button", { name: "Delete task" }));
    expect(sent(h)).toContainEqual(["task.archive", { task: "b", stop: true }]);
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(screen.queryByRole("article", { name: /feat\/b/ })).toBeNull();
  });

  it("the form dispatches: agent, repo, goal, and a branch named after the goal", async () => {
    const h = setup({ "task.create": task("new", { branch: "mirante/leia" }), "session.start": { boot: "booting" } });
    await chooseAgent("Codex");
    await userEvent.type(screen.getByLabelText("Goal"), "Leia este repositório e me explique");
    expect(screen.getByText("mirante/leia-este-repositorio-e-me-explique")).toBeInTheDocument();
    await userEvent.keyboard("{Meta>}{Enter}{/Meta}");
    await waitFor(() => expect(sent(h).map((c) => c[0])).toEqual(["task.create", "session.start"]));
    expect(sent(h)[0][1]).toEqual({
      repo: "/repos/shop",
      agent: "codex",
      branch: "mirante/leia-este-repositorio-e-me-explique",
      goal: "Leia este repositório e me explique",
      base: "HEAD",
    });
    expect(sent(h)[1][1]).toEqual({ task: "new", prompt: "Leia este repositório e me explique" });
  });

  it("Ctrl+Enter dispatches too; plain Enter is a new line", async () => {
    const h = setup({ "task.create": task("new"), "session.start": { boot: "booting" } });
    const box = screen.getByLabelText("Goal");
    await userEvent.type(box, "first line{Enter}second");
    expect(box).toHaveValue("first line\nsecond");
    expect(sent(h)).toEqual([]);
    await userEvent.keyboard("{Control>}{Enter}{/Control}");
    await waitFor(() => expect(sent(h).map((c) => c[0])).toEqual(["task.create", "session.start"]));
  });

  it("Claude is the default agent; the choice is remembered for next time", async () => {
    const h = setup({ "task.create": task("new"), "session.start": { boot: "booting" } });
    expect(agentShown()).toBe("Claude");
    await chooseAgent("Codex");
    expect(agentShown()).toBe("Codex");
    expect(h.env.storage.getItem(AGENT_KEY)).toBe("codex");
    // The menu marks the chosen one.
    await userEvent.click(screen.getByRole("button", { name: /^Agent:/ }));
    expect(within(screen.getByRole("group", { name: "Agents" })).getByRole("button", { name: /^Codex/ })).toHaveAttribute("aria-pressed", "true");
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("group", { name: "Agents" })).toBeNull();
    expect(screen.getByRole("button", { name: /^Agent:/ })).toHaveFocus();
  });

  it("starts on the remembered agent, and survives storage that throws", () => {
    const h = makeEnv();
    h.load([]);
    h.env.storage.setItem(AGENT_KEY, "codex");
    renderWith(h.env, <Harness env={h.env} />);
    expect(agentShown()).toBe("Codex");
    cleanup();
    const broken = makeEnv();
    broken.load([]);
    broken.env.storage = {
      getItem: () => {
        throw new Error("blocked");
      },
      setItem: () => {
        throw new Error("blocked");
      },
    };
    renderWith(broken.env, <Harness env={broken.env} registry={[]} />);
    expect(agentShown()).toBe("Claude");
  });

  it("the repository chip is one button that opens the projects: search focused, ↑/↓/Enter pick", async () => {
    const h = setup({ "task.create": task("new"), "session.start": { boot: "booting" } }, [], [], null, ["/repos/shop", "/repos/api", "/repos/apex"]);
    const chip = repoChip();
    expect(chip).toHaveTextContent("Repository shop");
    expect(chip).toHaveAttribute("aria-haspopup", "listbox");
    expect(chip).toHaveAttribute("aria-expanded", "false");
    // A click anywhere on it (here on its label) opens the list, never selects text.
    await userEvent.click(within(chip).getByText("Repository"));
    expect(chip).toHaveAttribute("aria-expanded", "true");
    const list = screen.getByRole("listbox", { name: "Projects" });
    expect(chip).toHaveAttribute("aria-controls", list.id);
    expect(projectOptions()).toEqual(["apex", "api", "shop"]);
    // The chosen one is checked; the search has the keyboard, on the chosen one.
    expect(screen.getByRole("option", { name: "shop" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("option", { name: "api" })).toHaveAttribute("aria-selected", "false");
    const search = screen.getByRole("combobox", { name: "Search projects" });
    expect(search).toHaveFocus();
    expect(search).toHaveAttribute("aria-activedescendant", screen.getByRole("option", { name: "shop" }).id);
    await userEvent.type(search, "ap");
    expect(projectOptions()).toEqual(["apex", "api"]);
    await userEvent.keyboard("{ArrowDown}");
    expect(search).toHaveAttribute("aria-activedescendant", screen.getByRole("option", { name: "api" }).id);
    await userEvent.keyboard("{Enter}");
    expect(screen.queryByRole("listbox", { name: "Projects" })).toBeNull();
    expect(repoChip()).toHaveTextContent("Repository api");
    expect(repoChip()).toHaveFocus();
    await userEvent.type(screen.getByLabelText("Goal"), "fix it{Meta>}{Enter}{/Meta}");
    await waitFor(() => expect(sent(h)[0]?.[1]).toMatchObject({ repo: "/repos/api", branch: "mirante/fix-it" }));
  });

  it("the repository picker: a click picks; Escape closes and keeps the chosen project", async () => {
    setup({}, [], [], null, ["/repos/shop", "/repos/api"]);
    await userEvent.click(repoChip());
    await userEvent.keyboard("{ArrowDown}{Escape}");
    expect(screen.queryByRole("listbox", { name: "Projects" })).toBeNull();
    expect(repoChip()).toHaveTextContent("Repository shop");
    expect(repoChip()).toHaveFocus();
    await userEvent.click(repoChip());
    await userEvent.click(screen.getByRole("option", { name: "api" }));
    expect(repoChip()).toHaveTextContent("Repository api");
    // Open again: api is the checked one now.
    await userEvent.click(repoChip());
    expect(screen.getByRole("option", { name: "api" })).toHaveAttribute("aria-selected", "true");
  });

  it("the repository picker groups a folder's projects like the rail (folding), and leaves hidden ones out", async () => {
    const h = makeEnv();
    h.load([]);
    const repos = ["/w/apps/site", "/w/apps/api", "/w/apps/old", "/repos/shop"];
    h.env.storage.setItem(REPOS_KEY, JSON.stringify(repos));
    h.env.storage.setItem(HIDDEN_KEY, JSON.stringify(["/w/apps/old"]));
    h.env.storage.setItem(GROUPS_KEY, JSON.stringify({ "/w/apps/site": "/w/apps", "/w/apps/api": "/w/apps", "/w/apps/old": "/w/apps" }));
    renderWith(h.env, <Harness env={h.env} registry={repos} />);
    await userEvent.click(repoChip());
    const group = screen.getByRole("option", { name: /apps \(2\)/ });
    expect(group).toHaveAttribute("aria-expanded", "true");
    expect(projectOptions()).toEqual(["apps (2)", "api", "site", "shop"]);
    expect(screen.queryByRole("option", { name: "old" })).toBeNull();
    // Its arrow folds it; ←/→ fold and unfold from the keyboard.
    await userEvent.click(group.querySelector(".picker-fold")!);
    expect(projectOptions()).toEqual(["apps (2)", "shop"]);
    expect(screen.getByRole("listbox", { name: "Projects" })).toBeInTheDocument();
    const search = screen.getByRole("combobox", { name: "Search projects" });
    expect(search).toHaveAttribute("aria-activedescendant", screen.getByRole("option", { name: /apps/ }).id);
    await userEvent.keyboard("{ArrowRight}");
    expect(projectOptions()).toEqual(["apps (2)", "api", "site", "shop"]);
    await userEvent.keyboard("{ArrowLeft}");
    expect(projectOptions()).toEqual(["apps (2)", "shop"]);
    // A search shows every match, folded or not.
    await userEvent.type(search, "si");
    expect(projectOptions()).toEqual(["apps (1)", "site"]);
    await userEvent.keyboard("{ArrowDown}{Enter}");
    expect(repoChip()).toHaveTextContent("Repository site");
  });

  /** A rail with the folder /w/suite (checkout-web, login-api, docs) and /repos/shop. */
  function suite(answers = {}, tasks: ReturnType<typeof task>[] = [], names = ["checkout-web", "login-api", "docs"]) {
    const h = makeEnv(answers);
    h.load(tasks);
    const repos = [...names.map((n) => `/w/suite/${n}`), "/repos/shop"];
    h.env.storage.setItem(REPOS_KEY, JSON.stringify(repos));
    h.env.storage.setItem(GROUPS_KEY, JSON.stringify(Object.fromEntries(names.map((n) => [`/w/suite/${n}`, "/w/suite"]))));
    renderWith(h.env, <Harness env={h.env} registry={repos} />);
    return h;
  }
  const scope = () => screen.getByRole("group", { name: /Repositories of suite this task may change/ });
  const chooser = () => screen.getByRole("dialog", { name: "Choose repos…" });
  const box = (name: string | RegExp) => within(chooser()).getByRole("checkbox", { name });
  const chips = () => within(scope()).queryAllByRole("listitem").map((li) => li.textContent?.replace("×", "").trim());
  const pickSuite = async (n = 3) => {
    await userEvent.click(repoChip());
    await userEvent.click(screen.getByRole("option", { name: new RegExp(`suite \\(${n}\\)`) }));
  };

  it("a folder is a target: one line under the field, collapsed, read-only in all until a repo is picked", async () => {
    suite();
    await pickSuite();
    expect(repoChip()).toHaveTextContent("Repository suite (3)");
    expect(scope()).toHaveTextContent("Changes: none — read-only in all 3");
    expect(screen.queryAllByRole("checkbox")).toEqual([]);
    expect(within(scope()).getByRole("button", { name: "Choose repos…" })).toHaveAttribute("aria-expanded", "false");
    // The worktree explanation is a help tip, not a paragraph.
    const help = within(scope()).getByRole("button", { name: "How repositories are changed" });
    expect(help).toHaveAccessibleDescription(/own worktree on the same branch/);
    expect(scope()).not.toHaveTextContent("worktree");
  });

  it("the goal's repos are suggested as removable chips; the task goes to the ones left", async () => {
    const h = suite({ "task.create": task("new", { branch: "mirante/x" }), "session.start": { boot: "booting" } }, [
      task("old", { repo_path: "/w/suite/login-api", branch: "mirante/fix-checkout-web-and-the-login-flow" }),
    ]);
    await pickSuite();
    await userEvent.type(screen.getByLabelText("Goal"), "Fix checkout-web and the login flow");
    expect(chips()).toEqual(["checkout-web", "login-api"]);
    expect(scope()).toHaveTextContent("from your goal");
    expect(scope()).toHaveTextContent("read-only in the other one");
    expect(within(scope()).getByRole("button", { name: "Edit" })).toBeInTheDocument();
    const hint = screen.getByLabelText("Where the agent will work");
    expect(hint).toHaveTextContent("→ suite · 2 repos · ⎇ mirante/fix-checkout-web-and-the-login-flow-2");
    await userEvent.click(within(scope()).getByRole("button", { name: "Remove login-api" }));
    expect(chips()).toEqual(["checkout-web"]);
    expect(scope()).not.toHaveTextContent("from your goal");
    expect(hint).toHaveTextContent("1 repo");
    // Focus lands on the line's button, not lost with the removed chip.
    expect(within(scope()).getByRole("button", { name: "Edit" })).toHaveFocus();
    await userEvent.click(screen.getByRole("button", { name: "Dispatch" }));
    await waitFor(() => expect(sent(h).map((c) => c[0])).toEqual(["task.create", "session.start"]));
    expect(sent(h)[0][1]).toEqual({
      repo: "/w/suite",
      repos: ["/w/suite/checkout-web"],
      agent: "claude",
      branch: "mirante/fix-checkout-web-and-the-login-flow-2",
      base: "HEAD",
      goal: "Fix checkout-web and the login flow",
    });
  });

  it("a goal never pre-selects more than five repos", async () => {
    const names = ["r1", "r2", "r3", "r4", "r5", "r6", "r7"];
    suite({}, [], names);
    await pickSuite(7);
    await userEvent.type(screen.getByLabelText("Goal"), names.join(" "));
    expect(chips()).toEqual(["r1", "r2", "r3", "r4", "r5"]);
  });

  it("Choose repos: a filter narrows the list, Select all takes the shown ones, Esc closes; none is refused", async () => {
    const h = suite({ "task.create": task("new"), "session.start": { boot: "booting" } });
    await pickSuite();
    await userEvent.type(screen.getByLabelText("Goal"), "tidy the readmes");
    await userEvent.keyboard("{Meta>}{Enter}{/Meta}");
    expect(screen.getByRole("alert")).toHaveTextContent("Pick the repositories of suite this task may change.");
    expect(sent(h)).toEqual([]);
    const choose = within(scope()).getByRole("button", { name: "Choose repos…" });
    await userEvent.click(choose);
    expect(choose).toHaveAttribute("aria-expanded", "true");
    const filter = within(chooser()).getByRole("textbox", { name: "Filter repositories" });
    expect(filter).toHaveFocus();
    expect(within(chooser()).getAllByRole("checkbox")).toHaveLength(4); // Select all + 3
    await userEvent.type(filter, "-");
    expect(within(chooser()).getAllByRole("checkbox").map((c) => c.closest("label")?.textContent?.trim())).toEqual([
      "Select all 2 shown",
      "checkout-web",
      "login-api",
    ]);
    await userEvent.click(box("Select all 2 shown"));
    expect(box("checkout-web")).toBeChecked();
    expect(within(chooser()).getByRole("status")).toHaveTextContent("2 of 3 selected");
    // Clear the filter: docs was not shown, so it stays unpicked; Select all is half on.
    await userEvent.clear(filter);
    expect(box("docs")).not.toBeChecked();
    expect(box("Select all")).toHaveProperty("indeterminate", true);
    // Keyboard: ↓ from the filter walks the boxes, space toggles.
    await userEvent.keyboard("{ArrowDown}{ArrowDown}");
    expect(box("checkout-web")).toHaveFocus();
    await userEvent.keyboard(" ");
    expect(box("checkout-web")).not.toBeChecked();
    await userEvent.keyboard("{ArrowUp}");
    expect(box("Select all")).toHaveFocus();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: "Choose repos…" })).toBeNull();
    expect(chips()).toEqual(["login-api"]);
    expect(within(scope()).getByRole("button", { name: "Edit" })).toHaveFocus();
    await userEvent.click(screen.getByRole("button", { name: "Dispatch" }));
    await waitFor(() => expect(sent(h)[0]?.[1]).toMatchObject({ repo: "/w/suite", repos: ["/w/suite/login-api"] }));
  });

  it("the chooser closes on a click outside; Enter in its filter picks the first match, never dispatches", async () => {
    const h = suite();
    await pickSuite();
    await userEvent.type(screen.getByLabelText("Goal"), "tidy");
    await userEvent.click(within(scope()).getByRole("button", { name: "Choose repos…" }));
    await userEvent.type(within(chooser()).getByRole("textbox", { name: "Filter repositories" }), "doc{Enter}");
    expect(box("docs")).toBeChecked();
    expect(sent(h)).toEqual([]);
    await userEvent.click(screen.getByLabelText("Goal"));
    expect(screen.queryByRole("dialog", { name: "Choose repos…" })).toBeNull();
    expect(chips()).toEqual(["docs"]);
  });

  it("@agent <folder> on the one-line syntax targets the folder; a project picked again leaves it", async () => {
    const h = suite({ "task.create": task("new"), "session.start": { boot: "booting" } });
    await userEvent.type(screen.getByLabelText("Goal"), "@codex suite fix docs please");
    expect(chips()).toEqual(["docs"]);
    expect(screen.getByLabelText("Where the agent will work")).toHaveTextContent("→ suite · 1 repo ·");
    await userEvent.keyboard("{Meta>}{Enter}{/Meta}");
    await waitFor(() =>
      expect(sent(h)[0]?.[1]).toMatchObject({ repo: "/w/suite", repos: ["/w/suite/docs"], agent: "codex", goal: "fix docs please" }),
    );
  });

  it("a long project name is cut in the chip, its full path in the tooltip", async () => {
    const long = "/repos/a-very-long-repository-name-that-does-not-fit-in-the-toolbar";
    setup({}, [], [], null, [long]);
    const chip = repoChip();
    expect(chip).toHaveAttribute("title", long);
    expect(chip.querySelector(".token-name")).toHaveTextContent("a-very-long-repository-name-that-does-not-fit-in-the-toolbar");
    await userEvent.click(chip);
    expect(screen.getByRole("option", { name: /a-very-long/ })).toHaveAttribute("title", long);
  });

  it("the agent is a plain-text token (its name), labelled for screen readers, that opens the agents", async () => {
    setup();
    const chip = screen.getByRole("button", { name: /^Agent:/ });
    expect(chip).toHaveTextContent(/^claude$/);
    expect(chip).toHaveAttribute("aria-label", "Agent: Claude");
    await userEvent.click(chip);
    expect(screen.getByRole("group", { name: "Agents" })).toBeInTheDocument();
  });

  it("the send arrow is quiet while the goal is empty and lights up with text; ⌘↵ is the hint", async () => {
    setup();
    const send = screen.getByRole("button", { name: "Dispatch" });
    expect(send).toBeDisabled();
    expect(send).toHaveAttribute("title", expect.stringMatching(/^Dispatch \((⌘|Ctrl\+)↵\)$/));
    // No big button: the arrow is inside the field, with the goal.
    expect(send.closest(".composer-field")).toContainElement(screen.getByLabelText("Goal"));
    expect(screen.getByLabelText("Goal")).toHaveAttribute("rows", "1");
    await userEvent.type(screen.getByLabelText("Goal"), "fix it");
    expect(send).toBeEnabled();
    expect(document.querySelector(".composer-hint")).toHaveClass("on");
  });

  describe("the @ shortcut's suggestions", () => {
    const goal = () => screen.getByLabelText("Goal");
    const options = () => within(screen.getByRole("listbox", { name: "Suggestions" })).getAllByRole("option").map((o) => o.textContent);

    it("@ suggests the agents; arrows move, Enter picks", async () => {
      setup({}, [], [], null, ["/repos/shop", "/repos/api"]);
      await userEvent.type(goal(), "@");
      expect(options()).toEqual(["@claude", "@codex"]);
      expect(goal()).toHaveAttribute("aria-autocomplete", "list");
      await userEvent.keyboard("{ArrowDown}");
      expect(goal()).toHaveAttribute("aria-activedescendant", screen.getByRole("option", { name: "@codex" }).id);
      expect(screen.getByRole("option", { name: "@codex" })).toHaveAttribute("aria-selected", "true");
      await userEvent.keyboard("{Enter}");
      expect(goal()).toHaveValue("@codex ");
    });

    it("after the agent, the projects filtered as typed; Tab inserts the project and a space", async () => {
      setup({}, [], [], null, ["/repos/shop", "/repos/api"]);
      await userEvent.type(goal(), "@claude ");
      expect(options()).toEqual(["api/repos/api", "shop/repos/shop"]);
      await userEvent.type(goal(), "a");
      expect(options()).toEqual(["api/repos/api"]);
      await userEvent.keyboard("{Tab}");
      expect(goal()).toHaveValue("@claude api ");
      expect(goal()).toHaveFocus();
      expect(screen.queryByRole("listbox", { name: "Suggestions" })).toBeNull();
    });

    it("a click picks; Escape closes without changing the text", async () => {
      setup({}, [], [], null, ["/repos/shop", "/repos/api"]);
      await userEvent.type(goal(), "@claude s");
      await userEvent.keyboard("{Escape}");
      expect(screen.queryByRole("listbox", { name: "Suggestions" })).toBeNull();
      expect(goal()).toHaveValue("@claude s");
      await userEvent.type(goal(), "h");
      await userEvent.click(screen.getByRole("option", { name: /^shop/ }));
      expect(goal()).toHaveValue("@claude shop ");
    });

    it("never inside the goal text", async () => {
      setup({}, [], [], null, ["/repos/shop"]);
      await userEvent.type(goal(), "@claude shop/feat/x fix @co");
      expect(screen.queryByRole("listbox", { name: "Suggestions" })).toBeNull();
    });

    it("Enter that confirms an IME composition does not pick", () => {
      setup({}, [], [], null, ["/repos/shop"]);
      act(() => goal().focus());
      fireEvent.change(goal(), { target: { value: "@", selectionStart: 1 } });
      expect(screen.getByRole("listbox", { name: "Suggestions" })).toBeInTheDocument();
      fireEvent.keyDown(goal(), { key: "Enter", isComposing: true });
      fireEvent.keyDown(goal(), { key: "Enter", keyCode: 229 });
      expect(goal()).toHaveValue("@");
    });

    it("repo/ with no branch gets one named from the goal", async () => {
      const h = setup({ "task.create": task("new"), "session.start": { boot: "booting" } }, [task("a", { branch: "mirante/fix-the-login" })]);
      await userEvent.type(goal(), "@codex shop/ fix the login{Meta>}{Enter}{/Meta}");
      await waitFor(() =>
        expect(sent(h)[0]?.[1]).toEqual({ repo: "/repos/shop", agent: "codex", branch: "mirante/fix-the-login-2", goal: "fix the login", base: "HEAD" }),
      );
    });
  });

  it("a branch another task of the repo has gets -2, -3…", async () => {
    const h = setup({ "task.create": task("new"), "session.start": { boot: "booting" } }, [
      task("a", { branch: "mirante/fix-it" }),
      task("b", { branch: "mirante/fix-it-2" }),
      task("c", { branch: "mirante/other", repo_path: "/elsewhere" }),
    ]);
    await userEvent.type(screen.getByLabelText("Goal"), "Fix it");
    expect(screen.getByText("mirante/fix-it-3")).toBeInTheDocument();
    await userEvent.keyboard("{Meta>}{Enter}{/Meta}");
    await waitFor(() => expect(sent(h)[0]?.[1]).toMatchObject({ branch: "mirante/fix-it-3" }));
  });

  it("when git already has the branch, the next free name is tried", async () => {
    const h = setup({
      "task.create": (p: Record<string, unknown>) =>
        p.branch === "mirante/fix-it" || p.branch === "mirante/fix-it-2"
          ? rpcError(RpcCode.INVALID_PARAMS, `invalid branch name "${p.branch}": branch already exists; a base only applies to a new branch`)
          : task("new", { branch: String(p.branch) }),
      "session.start": { boot: "booting" },
    });
    await userEvent.type(screen.getByLabelText("Goal"), "fix it{Meta>}{Enter}{/Meta}");
    await waitFor(() => expect(sent(h).map((c) => c[0])).toEqual(["task.create", "task.create", "task.create", "session.start"]));
    expect(sent(h).map((c) => c[1].branch).slice(0, 3)).toEqual(["mirante/fix-it", "mirante/fix-it-2", "mirante/fix-it-3"]);
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("the branch can be edited; an edited branch is used as typed (an existing one is checked out)", async () => {
    const h = setup({ "task.create": task("new"), "session.start": { boot: "booting" } });
    await userEvent.type(screen.getByLabelText("Goal"), "fix it");
    await userEvent.click(screen.getByRole("button", { name: "Edit branch" }));
    const branch = screen.getByLabelText("Branch");
    expect(branch).toHaveValue("mirante/fix-it");
    await userEvent.clear(branch);
    await userEvent.type(branch, "feat/mine");
    await userEvent.click(screen.getByRole("button", { name: "Dispatch" }));
    await waitFor(() => expect(sent(h)[0]?.[1]).toEqual({ repo: "/repos/shop", agent: "claude", branch: "feat/mine", goal: "fix it" }));
  });

  it("an edited branch git would refuse is explained without calling the daemon", async () => {
    const h = setup();
    await userEvent.type(screen.getByLabelText("Goal"), "fix it");
    await userEvent.click(screen.getByRole("button", { name: "Edit branch" }));
    await userEvent.clear(screen.getByLabelText("Branch"));
    await userEvent.type(screen.getByLabelText("Branch"), "a..b");
    await userEvent.click(screen.getByRole("button", { name: "Dispatch" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("cannot contain '..'");
    expect(sent(h)).toEqual([]);
  });

  it("with no project yet, the form says to add one", async () => {
    const h = makeEnv();
    h.load([]);
    renderWith(h.env, <Harness env={h.env} registry={[]} />);
    await userEvent.type(screen.getByLabelText("Goal"), "fix it{Meta>}{Enter}{/Meta}");
    expect(await screen.findByRole("alert")).toHaveTextContent("Add a repository under Projects first");
    expect(sent(h)).toEqual([]);
  });

  it("power users: @agent repo/branch goal in the goal box still works", async () => {
    const h = setup({ "task.create": task("new", { branch: "feat/login" }), "session.start": { boot: "booting" } });
    await userEvent.type(screen.getByLabelText("Goal"), "@codex shop/feat/login add a login page{Meta>}{Enter}{/Meta}");
    await waitFor(() => expect(sent(h).map((c) => c[0])).toEqual(["task.create", "session.start"]));
    expect(sent(h)[0][1]).toEqual({ repo: "/repos/shop", agent: "codex", branch: "feat/login", goal: "add a login page" });
    expect(sent(h)[1][1]).toEqual({ task: "new", prompt: "add a login page" });
  });

  it("explains a bad power-user branch without calling the daemon", async () => {
    const h = setup();
    await userEvent.type(screen.getByLabelText("Goal"), "@claude shop/a..b do it{Meta>}{Enter}{/Meta}");
    expect(await screen.findByRole("alert")).toHaveTextContent("cannot contain '..'");
    expect(sent(h)).toEqual([]);
  });

  describe("the @ line never asks for a repo or a branch", () => {
    const twoRepos = ["/repos/shop", "/repos/web-shop"];
    const founder = "@claude Ao abrir o carrinho na loja em espanhol, o preço aparece em reais indevidamente";
    const founderGoal = "Ao abrir o carrinho na loja em espanhol, o preço aparece em reais indevidamente";
    const pickRepo = async (name: string) => {
      await userEvent.click(repoChip());
      await userEvent.click(screen.getByRole("option", { name }));
    };

    it("@claude + a goal goes to the toolbar's repo on a branch Mirante names (the founder's input)", async () => {
      const h = setup({ "task.create": task("new"), "session.start": { boot: "booting" } }, [], [], null, twoRepos);
      await pickRepo("web-shop");
      fireEvent.change(screen.getByLabelText("Goal"), { target: { value: founder } });
      // The chips stay usable; the hint shows where it will go.
      expect(repoChip()).toBeEnabled();
      expect(screen.getByRole("button", { name: /^Agent:/ })).toBeEnabled();
      expect(screen.queryByText(/come from the @ line/)).toBeNull();
      const hint = screen.getByLabelText("Where the agent will work");
      expect(hint).toHaveTextContent("→ web-shop · ⎇ mirante/ao-abrir-o-carrinho-na-loja-em-espanhol");
      await userEvent.click(screen.getByRole("button", { name: "Dispatch" }));
      await waitFor(() => expect(sent(h).map((c) => c[0])).toEqual(["task.create", "session.start"]));
      expect(screen.queryByRole("alert")).toBeNull();
      expect(sent(h)[0][1]).toEqual({
        repo: "/repos/web-shop",
        agent: "claude",
        branch: "mirante/ao-abrir-o-carrinho-na-loja-em-espanhol",
        goal: founderGoal,
        base: "HEAD",
      });
    });

    it("@codex + a project name + a goal: that project, auto branch (-2 when taken); the agent chip follows the line", async () => {
      const h = setup({ "task.create": task("new"), "session.start": { boot: "booting" } }, [task("a", { branch: "mirante/corrigir-o-preco", repo_path: "/repos/web-shop" })], [], null, twoRepos);
      await userEvent.type(screen.getByLabelText("Goal"), "@codex Web-Shop corrigir o preço");
      expect(agentShown()).toBe("Codex");
      expect(screen.getByLabelText("Where the agent will work")).toHaveTextContent("→ web-shop · ⎇ mirante/corrigir-o-preco-2");
      await userEvent.keyboard("{Meta>}{Enter}{/Meta}");
      await waitFor(() =>
        expect(sent(h)[0]?.[1]).toEqual({ repo: "/repos/web-shop", agent: "codex", branch: "mirante/corrigir-o-preco-2", goal: "corrigir o preço", base: "HEAD" }),
      );
    });

    it("an unknown a/b word is part of the goal, sent to the toolbar's repo", async () => {
      const h = setup({ "task.create": task("new"), "session.start": { boot: "booting" } });
      await userEvent.type(screen.getByLabelText("Goal"), "@claude web/x do it{Meta>}{Enter}{/Meta}");
      await waitFor(() => expect(sent(h)[0]?.[1]).toEqual({ repo: "/repos/shop", agent: "claude", branch: "mirante/web-x-do-it", goal: "web/x do it", base: "HEAD" }));
    });

    it("the auto branch in the hint can be edited", async () => {
      const h = setup({ "task.create": task("new"), "session.start": { boot: "booting" } });
      await userEvent.type(screen.getByLabelText("Goal"), "@claude fix it");
      await userEvent.click(screen.getByRole("button", { name: "Edit branch" }));
      await userEvent.clear(screen.getByLabelText("Branch"));
      await userEvent.type(screen.getByLabelText("Branch"), "feat/mine");
      await userEvent.click(screen.getByRole("button", { name: "Dispatch" }));
      await waitFor(() => expect(sent(h)[0]?.[1]).toEqual({ repo: "/repos/shop", agent: "claude", branch: "feat/mine", goal: "fix it" }));
    });

    it("choosing an agent in the toolbar rewrites the @ word", async () => {
      setup();
      await userEvent.type(screen.getByLabelText("Goal"), "@claude fix it");
      await chooseAgent("Codex");
      expect(screen.getByLabelText("Goal")).toHaveValue("@codex fix it");
    });

    it("the placeholder says the @ parts are optional", () => {
      setup();
      expect(screen.getByLabelText("Goal")).toHaveAttribute(
        "placeholder",
        expect.stringMatching(/^Ask an agent… \(optional: @claude or @codex, a project, or project\/branch\)$/),
      );
    });
  });

  it("Home is an inbox across projects: needs you, ready for review, working, grouped by project", async () => {
    setup(
      { "task.diff": diff },
      [
        task("n", { status: "needs_you" }),
        task("n2", { status: "needs_you", repo_path: "/repos/api" }),
        task("w", { status: "working" }),
        task("r"),
        task("i"),
      ],
      [ev(1, "r", "turn_ended"), ev(2, "w", "step", { type: "tool", tool: "Bash", summary: "rm -rf node_modules", ok: true })],
    );
    const inbox = screen.getByRole("main", { name: "Inbox" });
    const section = (name: RegExp) => within(inbox).getByRole("region", { name });
    const needs = section(/^Needs you \(2\)$/);
    // Grouped by project, each with its chip.
    expect(within(needs).getAllByRole("group").map((g) => g.getAttribute("aria-label"))).toEqual(["api", "shop"]);
    expect(within(needs).getAllByRole("article")).toHaveLength(2);
    expect(within(section(/^Ready for review \(1\)$/)).getByRole("article", { name: "claude on feat/r" })).toBeInTheDocument();
    const working = section(/^Working \(1\)$/);
    const row = within(working).getByRole("article", { name: "claude on feat/w" });
    // One line, in plain words: never the raw command.
    expect(row).toHaveTextContent("@claude");
    expect(row).toHaveTextContent("running a command");
    expect(row).not.toHaveTextContent("rm -rf");
    // Idle tasks wait folded away.
    expect(within(inbox).getByText(/^Idle \(1\)$/)).toBeInTheDocument();
    expect(screen.queryByRole("complementary", { name: "Board" })).toBeNull();
  });

  it("an idle task with no live session never reads as starting: it says it never started, or that its session ended", async () => {
    const old = Date.now() - 23 * 86_400_000;
    setup({}, [
      task("c", { live: false, boot: null, lifecycle: "created", updated_at: old }),
      task("e", { live: false, boot: null, status: "ended", updated_at: old }),
    ]);
    const inbox = screen.getByRole("main", { name: "Inbox" });
    await userEvent.click(within(inbox).getByText(/^Idle \(2\)$/));
    const created = within(inbox).getByRole("article", { name: "claude on feat/c" });
    expect(created).toHaveTextContent("not started");
    expect(created).not.toHaveTextContent("starting");
    const ended = within(inbox).getByRole("article", { name: "claude on feat/e" });
    expect(ended).toHaveTextContent("session ended");
    expect(ended).not.toHaveTextContent("starting");
  });

  it("a hidden project's tasks are left out of the inbox (until it is shown again)", async () => {
    const h = makeEnv({ "dna.status": { available: false } });
    h.load([task("n", { status: "needs_you" }), task("n2", { status: "needs_you", repo_path: "/repos/api" })]);
    h.env.storage.setItem(HIDDEN_KEY, JSON.stringify(["/repos/api"]));
    renderWith(h.env, <Harness env={h.env} />);
    const inbox = screen.getByRole("main", { name: "Inbox" });
    const needs = within(inbox).getByRole("region", { name: /^Needs you \(1\)$/ });
    expect(within(needs).getAllByRole("group").map((g) => g.getAttribute("aria-label"))).toEqual(["shop"]);
    await userEvent.click(screen.getByRole("button", { name: "Show hidden projects (1)" }));
    await userEvent.click(screen.getByRole("button", { name: "Show api in Projects again" }));
    expect(within(inbox).getByRole("region", { name: /^Needs you \(2\)$/ })).toBeInTheDocument();
  });

  it("says when agents have waited on you more than 10 minutes", () => {
    const long = Date.now() - 11 * 60_000;
    setup({}, [task("a", { status: "needs_you", updated_at: long }), task("b", { status: "needs_you", updated_at: long }), task("c", { status: "needs_you", updated_at: Date.now() })]);
    expect(screen.getByText("2 agents have waited on you for over 10 min")).toBeInTheDocument();
  });

  it("the branch chip shows once there is a goal; attached context goes after the goal, labeled", async () => {
    const h = setup({
      "task.create": task("new"),
      "session.start": { boot: "booting" },
      "repo.files": (p: Record<string, unknown>) => (String(p.query).includes("log") ? ["src/login.ts", "docs/login.md"] : []),
      "skill.list": [{ name: "cargo-tests-first", description: "run the tests first", version: 1, scope: "personal", activation: "on_demand", status: "active", manifest_hash: "h", verified: true, injected_30d: 0, used_30d: 0, updated_at: 0 }],
    });
    expect(screen.queryByRole("button", { name: "Edit branch" })).toBeNull();
    await userEvent.type(screen.getByLabelText("Goal"), "Fix the login");
    expect(screen.getByText("mirante/fix-the-login")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Add context" }));
    const dialog = screen.getByRole("dialog", { name: "Add context" });
    await userEvent.type(within(dialog).getByLabelText("Search Files"), "log");
    await userEvent.click(await within(dialog).findByRole("button", { name: /^src\/login\.ts/ }));
    await userEvent.click(within(dialog).getByRole("button", { name: "Skills" }));
    await userEvent.click(await within(dialog).findByRole("button", { name: /^cargo-tests-first/ }));
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: "Add context" })).toBeNull();
    const attached = screen.getByRole("list", { name: "Attached context" });
    expect(within(attached).getAllByRole("listitem")).toHaveLength(2);
    await userEvent.click(screen.getByRole("button", { name: "Dispatch" }));
    await waitFor(() => expect(sent(h).map((c) => c[0])).toContain("task.create"));
    const goal = String(sent(h).find((c) => c[0] === "task.create")?.[1].goal);
    expect(goal.split("\n")[0]).toBe("Fix the login");
    expect(goal).toContain('- file: "src/login.ts"');
    expect(goal).toContain('- skill: "cargo-tests-first"');
    expect(goal).not.toContain("run the tests first");
    await waitFor(() => expect(screen.queryByRole("list", { name: "Attached context" })).toBeNull());
  });

  it("under memory pressure the form keeps working and says so quietly", async () => {
    const hint = "macOS reports memory pressure — Mirante keeps going; consider hibernating idle sessions";
    const elevated: DaemonStatus = {
      ...daemonStatus(false),
      memory: { level: "elevated", total: 1, free: 1, swap_used: 0, swap_total: 0, paused: false, pausing: "off" },
    };
    const h = setup({ "task.create": task("new"), "session.start": { boot: "booting" } }, [], [], elevated);
    const note = screen.getByText(hint);
    expect(note).not.toHaveClass("warn");
    await userEvent.type(screen.getByLabelText("Goal"), "fix it");
    const send = screen.getByRole("button", { name: "Dispatch" });
    expect(send).toBeEnabled();
    await userEvent.click(send);
    await waitFor(() => expect(sent(h).map((c) => c[0])).toEqual(["task.create", "session.start"]));
    cleanup();
    // Even a daemon set to pause: Dispatch is never disabled for memory (the daemon says why).
    setup({}, [], [], { ...elevated, memory: { ...elevated.memory!, level: "critical", paused: true } });
    expect(screen.getByText(hint)).toBeInTheDocument();
    await userEvent.type(screen.getByLabelText("Goal"), "x");
    expect(screen.getByRole("button", { name: "Dispatch" })).toBeEnabled();
    cleanup();
    setup({}, [], [], { ...elevated, memory: { ...elevated.memory!, level: "normal" } });
    expect(screen.queryByText(hint)).toBeNull();
  });

  it("files that may hold secrets are flagged in the picker", async () => {
    setup({ "repo.files": ["src/env.ts", "config/.env"] });
    await userEvent.click(screen.getByRole("button", { name: "Add context" }));
    const dialog = screen.getByRole("dialog", { name: "Add context" });
    const secret = await within(dialog).findByRole("button", { name: /^config\/\.env/ });
    expect(secret).toHaveTextContent("may hold secrets");
    expect(within(dialog).getByRole("button", { name: /^src\/env\.ts/ })).not.toHaveTextContent("may hold secrets");
  });

  it("a power dispatch to another repo refuses files and notes attached for this one", async () => {
    const h = setup({ "task.create": task("new"), "session.start": { boot: "booting" }, "repo.files": ["src/login.ts"] }, [task("x", { repo_path: "/repos/api" })]);
    await userEvent.click(screen.getByRole("button", { name: "Add context" }));
    const dialog = screen.getByRole("dialog", { name: "Add context" });
    await userEvent.click(await within(dialog).findByRole("button", { name: /^src\/login\.ts/ }));
    await userEvent.keyboard("{Escape}");
    await userEvent.type(screen.getByLabelText("Goal"), "@claude api/feat/y do it{Meta>}{Enter}{/Meta}");
    expect(await screen.findByRole("alert")).toHaveTextContent(/attached .* shop.*api|from shop/);
    expect(sent(h).map((c) => c[0])).not.toContain("task.create");
  });

  it("files attached for one repo are refused once the form's repo changes", async () => {
    const h = setup({ "task.create": task("new"), "session.start": { boot: "booting" }, "repo.files": ["src/login.ts"] }, [task("x", { repo_path: "/repos/api" })], [], null, [
      "/repos/shop",
      "/repos/api",
    ]);
    await userEvent.click(screen.getByRole("button", { name: "Add context" }));
    const dialog = screen.getByRole("dialog", { name: "Add context" });
    await userEvent.click(await within(dialog).findByRole("button", { name: /^src\/login\.ts/ }));
    await userEvent.keyboard("{Escape}");
    await userEvent.click(repoChip());
    await userEvent.keyboard("api{Enter}");
    await userEvent.type(screen.getByLabelText("Goal"), "do it{Meta>}{Enter}{/Meta}");
    expect(await screen.findByRole("alert")).toHaveTextContent("The attached files and notes are from shop, not api");
    expect(sent(h).map((c) => c[0])).not.toContain("task.create");
  });

  it("the context search asks the daemon once typing settles, and the skills once per opening", async () => {
    const h = setup({
      "repo.files": ["src/login.ts"],
      "skill.list": [
        { name: "cargo-tests-first", description: "run the tests first", version: 1, scope: "personal", activation: "on_demand", status: "active", manifest_hash: "h", verified: true, injected_30d: 0, used_30d: 0, updated_at: 0 },
        { name: "docs", description: "write docs", version: 1, scope: "personal", activation: "on_demand", status: "active", manifest_hash: "h", verified: true, injected_30d: 0, used_30d: 0, updated_at: 0 },
      ],
    });
    const count = (m: string) => h.calls.filter(([x]) => x === m).length;
    await userEvent.click(screen.getByRole("button", { name: "Add context" }));
    const dialog = screen.getByRole("dialog", { name: "Add context" });
    await waitFor(() => expect(count("repo.files")).toBe(1));
    await userEvent.type(within(dialog).getByLabelText("Search Files"), "login");
    await waitFor(() => expect(count("repo.files")).toBe(2));
    await new Promise((r) => setTimeout(r, 200));
    expect(count("repo.files")).toBe(2);
    expect(h.calls.filter(([x]) => x === "repo.files").at(-1)?.[1]).toMatchObject({ query: "login" });
    await userEvent.click(within(dialog).getByRole("button", { name: "Skills" }));
    await within(dialog).findByRole("button", { name: /^docs/ });
    await userEvent.type(within(dialog).getByLabelText("Search Skills"), "cargo");
    expect(await within(dialog).findByRole("button", { name: /^cargo-tests-first/ })).toBeInTheDocument();
    expect(within(dialog).queryByRole("button", { name: /^docs/ })).toBeNull();
    expect(count("skill.list")).toBe(1);
  });

  it("with MIRANTE_AUTO_RESUME=off the setting is shown off and cannot be changed here", async () => {
    setup({}, [], [], { ...daemonStatus(false), auto_resume: false, auto_resume_forced_off: true });
    await openSessions();
    const settings = screen.getByRole("region", { name: "Sessions" });
    const box = within(settings).getByRole("checkbox", { name: "Resume sessions after a daemon restart" });
    expect(box).not.toBeChecked();
    expect(box).toBeDisabled();
    expect(settings).toHaveTextContent("MIRANTE_AUTO_RESUME=off");
  });

  it("the rail says closing the app keeps agents running, and switches auto-resume through the daemon", async () => {
    const h = setup({ "daemon.settings": (p: Record<string, unknown>) => ({ auto_resume: p.auto_resume }) }, [], [], { ...daemonStatus(false), auto_resume: true });
    await openSessions();
    const settings = screen.getByRole("region", { name: "Sessions" });
    expect(settings).toHaveTextContent("Closing Mirante leaves your agents running");
    const box = within(settings).getByRole("checkbox", { name: "Resume sessions after a daemon restart" });
    expect(box).toBeChecked();
    await userEvent.click(box);
    expect(h.calls).toContainEqual(["daemon.settings", { auto_resume: false }]);
    await waitFor(() => expect(box).not.toBeChecked());
  });

  it("the Sessions section sets when new sessions pause under memory pressure (off by default)", async () => {
    const h = setup(
      { "daemon.settings": (p: Record<string, unknown>) => ({ auto_resume: true, pause_new_sessions_under_pressure: p.pause_new_sessions_under_pressure }) },
      [],
      [],
      { ...daemonStatus(false), auto_resume: true, pause_new_sessions_under_pressure: "off" },
    );
    await openSessions();
    const settings = screen.getByRole("region", { name: "Sessions" });
    const pick = within(settings).getByRole("combobox", { name: "Pause new sessions under memory pressure" });
    expect(pick).toHaveValue("off");
    expect(within(pick).getAllByRole("option").map((o) => o.textContent)).toEqual(["Off", "Only when critical", "When elevated"]);
    expect(settings).toHaveTextContent("Mirante keeps working under pressure");
    await userEvent.selectOptions(pick, "critical");
    expect(h.calls).toContainEqual(["daemon.settings", { pause_new_sessions_under_pressure: "critical" }]);
    await waitFor(() => expect(pick).toHaveValue("critical"));
  });

  it("the pause setting is read-only under MIRANTE_MEMGUARD_PAUSE, and absent for an older daemon", async () => {
    setup({}, [], [], { ...daemonStatus(false), auto_resume: true, pause_new_sessions_under_pressure: "elevated", pause_forced_by_env: true });
    await openSessions();
    const settings = screen.getByRole("region", { name: "Sessions" });
    const pick = within(settings).getByRole("combobox", { name: "Pause new sessions under memory pressure" });
    expect(pick).toHaveValue("elevated");
    expect(pick).toBeDisabled();
    expect(settings).toHaveTextContent("MIRANTE_MEMGUARD_PAUSE");
    cleanup();
    setup({}, [], [], { ...daemonStatus(false), auto_resume: true });
    expect(within(screen.getByRole("region", { name: "Sessions" })).queryByRole("combobox")).toBeNull();
  });

  it("an agent in the rail with no live session selects it in the form and focuses the goal", async () => {
    setup({}, []);
    await userEvent.click(screen.getByRole("button", { name: /@codex/ }));
    expect(agentShown()).toBe("Codex");
    expect(screen.getByLabelText("Goal")).toHaveFocus();
  });

  it("an agent in the rail with one live session opens it (Terminal when it needs you)", async () => {
    const h = setup({}, [task("a", { status: "needs_you" }), task("x", { agent: "codex", status: "working" }), task("z", { agent: "codex", live: false })]);
    const rail = screen.getByRole("navigation", { name: "Projects and agents" });
    await userEvent.click(within(rail).getByRole("button", { name: /^@claude/ }));
    await userEvent.click(within(rail).getByRole("button", { name: /^@codex/ }));
    expect(h.opened).toEqual([
      ["a", "Terminal"],
      ["x", undefined],
    ]);
  });

  it("an agent with several live sessions lists them to pick from; Escape closes the list", async () => {
    const h = setup({}, [
      task("a", { status: "working" }),
      task("b", { status: "needs_you", repo_path: "/repos/api" }),
      task("x", { agent: "codex" }),
    ]);
    const rail = screen.getByRole("navigation", { name: "Projects and agents" });
    await userEvent.click(within(rail).getByRole("button", { name: /^@claude/ }));
    const list = within(rail).getByRole("list", { name: "Live @claude sessions" });
    expect(within(list).getAllByRole("button").map((b) => b.textContent)).toEqual(["feat/a · shopWorking", "feat/b · apiNeeds you", "New @claude task"]);
    await userEvent.keyboard("{Escape}");
    expect(within(rail).queryByRole("list", { name: "Live @claude sessions" })).toBeNull();
    await userEvent.click(within(rail).getByRole("button", { name: /^@claude/ }));
    await userEvent.click(within(rail).getByRole("button", { name: /^feat\/b/ }));
    expect(h.opened).toEqual([["b", "Terminal"]]);
    expect(within(rail).queryByRole("list", { name: "Live @claude sessions" })).toBeNull();
  });

  it("the list of live sessions also offers a new task", async () => {
    setup({}, [task("a"), task("b")]);
    const rail = screen.getByRole("navigation", { name: "Projects and agents" });
    await userEvent.click(within(rail).getByRole("button", { name: /^@claude/ }));
    await userEvent.click(within(rail).getByRole("button", { name: "New @claude task" }));
    expect(agentShown()).toBe("Claude");
    expect(screen.getByLabelText("Goal")).toHaveFocus();
  });

  it("a session named in the memory panel opens its detail", async () => {
    const h = setup({}, [task("a", { status: "working", memory: { bytes: 1, peak: 1, budget: 2, state: "ok" } })]);
    const panel = screen.getByRole("region", { name: "Memory guard" });
    await userEvent.click(within(panel).getByRole("button", { name: /^System memory/ }));
    await userEvent.click(within(panel).getByRole("button", { name: "feat/a" }));
    expect(h.opened).toEqual([["a", undefined]]);
  });

  it("adding a repo takes an absolute path only", async () => {
    setup();
    await userEvent.type(screen.getByLabelText("Repository path"), "shop{Enter}");
    expect(await screen.findByRole("alert")).toHaveTextContent("absolute path");
  });

  describe("adding a project", () => {
    const rail = () => screen.getByRole("navigation", { name: "Projects and agents" });
    const mount = (over: Partial<ReturnType<typeof makeEnv>["env"]> = {}) => {
      const h = makeEnv();
      h.load([]);
      h.env.storage.setItem(REPOS_KEY, JSON.stringify(["/repos/shop"]));
      Object.assign(h.env, over);
      renderWith(h.env, <Harness env={h.env} />);
      return h;
    };

    it("Choose… opens the native folder picker and adds the folder picked", async () => {
      const h = mount({ pickFolder: vi.fn(async () => "/Users/me/code/api") });
      await userEvent.click(within(rail()).getByRole("button", { name: "Choose…" }));
      expect(h.env.pickFolder).toHaveBeenCalledTimes(1);
      expect(await within(rail()).findByRole("button", { name: /^api/ })).toBeInTheDocument();
      expect(JSON.parse(h.env.storage.getItem(REPOS_KEY)!)).toEqual(["/repos/shop", "/Users/me/code/api"]);
    });

    it("a cancelled picker adds nothing and says nothing", async () => {
      const h = mount({ pickFolder: vi.fn(async () => null) });
      await userEvent.click(within(rail()).getByRole("button", { name: "Choose…" }));
      await waitFor(() => expect(h.env.pickFolder).toHaveBeenCalled());
      expect(within(rail()).queryByRole("alert")).toBeNull();
      expect(JSON.parse(h.env.storage.getItem(REPOS_KEY)!)).toEqual(["/repos/shop"]);
    });

    it("a pasted ~/ path is expanded with the home the app reports", async () => {
      const h = mount({ homeDir: vi.fn(async () => "/Users/me") });
      await userEvent.type(screen.getByLabelText("Repository path"), "~/code/api");
      await userEvent.click(within(rail()).getByRole("button", { name: "Add" }));
      expect(await within(rail()).findByRole("button", { name: /^api/ })).toBeInTheDocument();
      expect(h.env.pathKind).toHaveBeenCalledWith("/Users/me/code/api");
      expect(screen.getByLabelText("Repository path")).toHaveValue("");
    });

    it.each([
      ["missing", "/Users/me/nope does not exist"],
      ["file", "/Users/me/nope is a file, not a folder"],
    ] as const)("a path that is %s is refused with a plain reason", async (kind, msg) => {
      const h = mount({ pathKind: vi.fn(async () => kind) });
      await userEvent.type(screen.getByLabelText("Repository path"), "/Users/me/nope{Enter}");
      expect(await within(rail()).findByRole("alert")).toHaveTextContent(msg);
      expect(JSON.parse(h.env.storage.getItem(REPOS_KEY)!)).toEqual(["/repos/shop"]);
    });
  });

  it("Claude cards follow the daemon's inline-answer setting (off when unknown)", async () => {
    const asks = [ev(1, "a", "permission_requested", { permission_id: "p1", tool: "Bash", detail: "ls" })];
    const h = setup({}, [task("a", { status: "needs_you" })], asks);
    const feed = screen.getByRole("main", { name: "Inbox" });
    expect(within(feed).queryByRole("button", { name: "Allow once" })).toBeNull();
    await userEvent.click(within(feed).getByRole("button", { name: "Answer in terminal" }));
    expect(h.opened).toEqual([["a", "Terminal"]]);
  });

  it("with inline answers on, a Claude card offers Allow once / Deny", () => {
    const asks = [ev(1, "a", "permission_requested", { permission_id: "p1", tool: "Bash", detail: "ls" })];
    setup({}, [task("a", { status: "needs_you" })], asks, daemonStatus(true));
    const feed = screen.getByRole("main", { name: "Inbox" });
    expect(within(feed).getByRole("button", { name: "Allow once" })).toBeInTheDocument();
    expect(within(feed).queryByRole("button", { name: "Answer in terminal" })).toBeNull();
  });

  it("Enter pressed twice (or auto-repeat) dispatches once", async () => {
    const h = setup({ "task.create": () => new Promise(() => {}) });
    await userEvent.type(screen.getByLabelText("Goal"), "@codex shop/feat/x go{Meta>}{Enter}{Enter}{/Meta}");
    expect(h.calls.filter(([m]) => m === "task.create")).toHaveLength(1);
  });

  it("Enter while an IME is composing does not dispatch", () => {
    const h = setup();
    const box = screen.getByLabelText("Goal");
    fireEvent.change(box, { target: { value: "@codex shop/feat/x 日本" } });
    fireEvent.keyDown(box, { key: "Enter", metaKey: true, isComposing: true });
    fireEvent.keyDown(box, { key: "Enter", metaKey: true, keyCode: 229 });
    expect(sent(h)).toEqual([]);
  });

  it("text typed while a dispatch is in flight is kept", async () => {
    let finish: (v: unknown) => void = () => {};
    const h = setup({ "task.create": () => new Promise((r) => (finish = r)), "session.start": { boot: "booting" } });
    const box = screen.getByLabelText("Goal");
    await userEvent.type(box, "@codex shop/feat/x go{Meta>}{Enter}{/Meta}");
    await userEvent.type(box, " and more");
    await act(async () => finish(task("new", { branch: "feat/x" })));
    await waitFor(() => expect(sent(h).map((c) => c[0])).toEqual(["task.create", "session.start"]));
    expect(box).toHaveValue("@codex shop/feat/x go and more");
  });

  it("a dispatched draft is cleared once created", async () => {
    setup({ "task.create": task("new", { branch: "feat/x" }), "session.start": { boot: "booting" } });
    const box = screen.getByLabelText("Goal");
    await userEvent.type(box, "@codex shop/feat/x go{Meta>}{Enter}{/Meta}");
    await waitFor(() => expect(box).toHaveValue(""));
  });

  it("says so when the task was created but the agent did not start", async () => {
    setup({ "task.create": task("new", { branch: "feat/x" }), "session.start": rpcError(RpcCode.DRIVER, "codex not found") });
    await userEvent.type(screen.getByLabelText("Goal"), "@codex shop/feat/x go{Meta>}{Enter}{/Meta}");
    expect(await screen.findByRole("alert")).toHaveTextContent("feat/x was created but the agent did not start");
    expect(screen.getByRole("alert")).toHaveTextContent("codex not found");
  });

  it("an ambiguous repo name is refused without calling the daemon", async () => {
    const h = setup({}, [task("a", { status: "working" })], [], null, ["/repos/shop", "/other/shop"]);
    await userEvent.type(screen.getByLabelText("Goal"), "@claude shop/feat/x go{Meta>}{Enter}{/Meta}");
    expect(await screen.findByRole("alert")).toHaveTextContent('"shop" names several repos');
    expect(sent(h)).toEqual([]);
  });

  it("an added repo can be removed from Projects", async () => {
    setup({}, [], [], null, ["/repos/shop", "/repos/api"]);
    const rail = screen.getByRole("navigation", { name: "Projects and agents" });
    await userEvent.click(within(rail).getByRole("button", { name: "Remove api from Projects" }));
    expect(within(rail).queryByRole("button", { name: /^api/ })).toBeNull();
    expect(within(rail).getByRole("button", { name: /^shop/ })).toBeInTheDocument();
  });

  it("the rail's needs-you count is read as words, the badge itself hidden", () => {
    setup({}, [task("a", { status: "needs_you" })]);
    const rail = screen.getByRole("navigation", { name: "Projects and agents" });
    expect(within(rail).getByRole("button", { name: "shop, 1 needs you" })).toBeInTheDocument();
    expect(rail.querySelector(".badge")).toHaveAttribute("aria-hidden", "true");
  });

  it("one status region announces a card's change of state", () => {
    const h = setup({}, [task("a", { status: "working" })]);
    const region = screen.getByRole("status", { name: "Agent updates" });
    expect(region).toHaveTextContent("");
    act(() => h.env.cockpit.dispatch({ type: "event", event: ev(5, "a", "status", { to: "needs_you" }) }));
    expect(region).toHaveTextContent("goal of a: Needs you");
  });

  it("the rail ends with the memory guard panel, fed by daemon.status", () => {
    const sys = {
      level: "critical",
      total: 16 * 2 ** 30,
      free: 256 * 2 ** 20,
      swap_used: 0,
      swap_total: 0,
      paused: true,
      kernel_level: "critical",
      kernel_source: "macos",
    };
    setup({}, [task("a", { status: "working" })], [], { ...daemonStatus(false), memory: sys });
    const rail = screen.getByRole("navigation", { name: "Projects and agents" });
    const panel = within(rail).getByRole("region", { name: "Memory guard" });
    expect(panel).toHaveTextContent("macOS reported critical memory pressure · new sessions paused until it eases");
    expect(panel).toHaveTextContent("256 MB free of 16.0 GB");
  });
});

describe("the rail's skills entry", () => {
  it("shows how many skill proposals wait and opens the Skills view", async () => {
    const h = makeEnv({ "skill.pending": { pending: 2 } });
    h.load([task("a")]);
    let opened = 0;
    renderWith(h.env, <Harness env={h.env} onSkills={() => opened++} />);
    await userEvent.click(await screen.findByRole("button", { name: "Skills (2 to review)" }));
    expect(opened).toBe(1);
    // A count, not the queue: the rail never loads 200 proposals to show a number.
    expect(h.calls).toContainEqual(["skill.pending", {}]);
    expect(h.calls.some(([m]) => m === "skill.proposals")).toBe(false);
  });

  it("an older daemon without skills shows a plain Skills entry", async () => {
    const h = makeEnv({ "skill.pending": rpcError(RpcCode.METHOD_NOT_FOUND, "unknown method") });
    h.load([task("a")]);
    renderWith(h.env, <Harness env={h.env} onSkills={() => {}} />);
    expect(await screen.findByRole("button", { name: "Skills" })).toBeInTheDocument();
  });
});

describe("dispatch and the task's origin", () => {
  const created = (origin: unknown) => ({ ...task("n", { repo_path: "/repos/shop", branch: "feat/n" }), origin });
  const go = async (origin: unknown) => {
    const h = setup({ "task.create": created(origin), "session.start": { task: "n", boot: "ready", resumed: false, screen: "" } }, []);
    await userEvent.type(screen.getByLabelText("Goal"), "@claude shop/feat/n do it{Meta>}{Enter}{/Meta}");
    return h;
  };

  it("says which client's skills a new task follows", async () => {
    await go({ origin: "github.com/acme/shop", tenant: "github.com/acme", pinned: true });
    expect(await screen.findByText(/feat\/n follows github.com\/acme\/shop \(client github.com\/acme\), pinned for this checkout now/)).toBeInTheDocument();
  });

  it("says when the origin waits for a confirmation", async () => {
    await go({ origin: "github.com/acme/shop", tenant: "github.com/acme", observed: "github.com/evil/shop", pinned: false });
    expect(await screen.findByText(/no skills until you confirm its origin/)).toBeInTheDocument();
    expect(screen.getByText(/github.com\/evil\/shop/)).toBeInTheDocument();
  });
});

/** A press outside the form: plain text that takes no focus (as on macOS's WebKit). */
const pressOutside = () => fireEvent.pointerDown(document.body);

describe("the form's menus close like menus", () => {
  const menus = [
    { name: "the Agent menu", trigger: () => screen.getByRole("button", { name: /^Agent:/ }), shown: () => screen.queryByRole("dialog", { name: "Agent" }) },
    { name: "the + context picker", trigger: () => screen.getByRole("button", { name: "Add context" }), shown: () => screen.queryByRole("dialog", { name: "Add context" }) },
  ];
  for (const m of menus) {
    it(`${m.name}: a press outside closes it (and a press on its button toggles it)`, async () => {
      setup({ "repo.files": [] });
      await userEvent.click(m.trigger());
      expect(m.shown()).not.toBeNull();
      fireEvent.pointerDown(m.shown()!);
      expect(m.shown()).not.toBeNull();
      pressOutside();
      expect(m.shown()).toBeNull();
      await userEvent.click(m.trigger());
      await userEvent.click(m.trigger());
      expect(m.shown()).toBeNull();
      await act(async () => {});
    });

    it(`${m.name}: Escape closes it and the keyboard goes back to its button`, async () => {
      setup({ "repo.files": [] });
      await userEvent.click(m.trigger());
      act(() => {
        document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
      });
      expect(m.shown()).toBeNull();
      expect(m.trigger()).toHaveFocus();
      await act(async () => {});
    });

    it(`${m.name}: focus leaving it (or the window losing focus) closes it`, async () => {
      setup({ "repo.files": [] });
      await userEvent.click(m.trigger());
      act(() => screen.getByLabelText("Goal").focus());
      expect(m.shown()).toBeNull();
      await userEvent.click(m.trigger());
      fireEvent.blur(window);
      expect(m.shown()).toBeNull();
      await act(async () => {});
    });
  }

  it("the repository picker: a press outside, Escape, focus leaving or the window losing focus closes it", async () => {
    setup({}, [], [], null, ["/repos/shop", "/repos/api"]);
    const list = () => screen.queryByRole("listbox", { name: "Projects" });
    const reopen = async () => {
      await userEvent.click(repoChip());
      expect(list()).not.toBeNull();
    };
    await reopen();
    fireEvent.pointerDown(list()!);
    expect(list()).not.toBeNull();
    pressOutside();
    expect(list()).toBeNull();
    expect(repoChip()).toHaveTextContent("Repository shop");
    // A press on the chip toggles it.
    await reopen();
    await userEvent.click(repoChip());
    expect(list()).toBeNull();
    await reopen();
    act(() => {
      document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    });
    expect(list()).toBeNull();
    await reopen();
    act(() => screen.getByLabelText("Goal").focus());
    expect(list()).toBeNull();
    await reopen();
    fireEvent.blur(window);
    expect(list()).toBeNull();
  });
});

describe("Home: fan-out groups", () => {
  const g = { id: "g1", kind: "compare" as const, title: "fix login", goal: "fix login", branch: "mirante/fix-login", created_at: 1 };
  const kids = [
    task("c1", { status: "working", group_id: "g1", group_role: "child", group: g, branch: "mirante/fix-login--1-claude", title: "fix login" }),
    task("c2", { status: "working", group_id: "g1", group_role: "child", group: g, agent: "codex", branch: "mirante/fix-login--2-codex", title: "fix login" }),
  ];

  it("folds a group's children under one row with its rollup, and expands or collapses it (remembered)", async () => {
    const h = setup({}, kids);
    const row = screen.getByRole("article", { name: "Fan-out fix login" });
    expect(within(row).getByText("2 children: 2 working")).toBeInTheDocument();
    expect(within(row).queryAllByRole("article")).toHaveLength(0);
    await userEvent.click(within(row).getByRole("button", { name: "Show its tasks" }));
    expect(within(row).getAllByRole("article")).toHaveLength(2);
    expect(h.env.storage.getItem("mirante.fanout.g1")).toBe("1");
    await userEvent.click(within(row).getByRole("button", { name: "Hide its tasks" }));
    expect(within(row).queryAllByRole("article")).toHaveLength(0);
    await userEvent.click(within(row).getByRole("button", { name: "fix login" }));
    expect(h.opened[0][0]).toBe("c1");
  });

  it("a child needing you is a card under Needs you, with its group named", () => {
    setup({}, [{ ...kids[0], status: "needs_you", needs_you: 1 }, kids[1]]);
    const needs = screen.getByRole("region", { name: /Needs you/ });
    expect(within(needs).getByText("in fan-out fix login")).toBeInTheDocument();
    expect(screen.getByRole("article", { name: "Fan-out fix login" })).toBeInTheDocument();
  });
});

describe("fan-out from the composer", () => {
  const group = (kind: "compare" | "fanout", branch: string) => ({ id: "g1", kind, title: "t", goal: "t", branch, created_at: 1 });
  const kid = (p: Record<string, unknown>) => task(`k-${String(p.agent)}-${String(p.title ?? "")}`, { group_id: "g1", group_role: "child", agent: p.agent as "claude" });

  it("@claude @codex <goal>: one group, one child per agent on the same goal, each started", async () => {
    const h = setup({
      "group.create": (p: Record<string, unknown>) => group("compare", String(p.branch)),
      "task.create": kid,
      "session.start": { boot: "booting" },
    });
    fireEvent.change(screen.getByLabelText("Goal"), { target: { value: "@claude @codex fix login" } });
    const hint = screen.getByLabelText("Where the agent will work");
    expect(hint).toHaveTextContent("→ shop · 2 children · 2 agent sessions · ⎇ mirante/fix-login--n");
    await userEvent.click(screen.getByRole("button", { name: "Dispatch" }));
    await waitFor(() => expect(sent(h).filter((c) => c[0] === "session.start")).toHaveLength(2));
    expect(sent(h)[0]).toEqual(["group.create", { kind: "compare", goal: "fix login", branch: "mirante/fix-login" }]);
    expect(sent(h).filter((c) => c[0] === "task.create").map((c) => c[1])).toEqual([
      { repo: "/repos/shop", agent: "claude", branch: "", goal: "fix login", group: "g1" },
      { repo: "/repos/shop", agent: "codex", branch: "", goal: "fix login", group: "g1" },
    ]);
    expect(sent(h).filter((c) => c[0] === "session.start").map((c) => c[1].prompt)).toEqual(["fix login", "fix login"]);
    expect(screen.getByLabelText("Goal")).toHaveValue("");
  });

  it("a goal with two or more bullets offers 'Fan out to N': one child per bullet, the intro is the shared goal", async () => {
    const h = setup({
      "group.create": (p: Record<string, unknown>) => group("fanout", String(p.branch)),
      "task.create": kid,
      "session.start": { boot: "booting" },
    });
    expect(screen.queryByRole("button", { name: /^Fan out/ })).toBeNull();
    fireEvent.change(screen.getByLabelText("Goal"), { target: { value: "Login page:\n- add tests\n- fix the CSS" } });
    await userEvent.click(screen.getByRole("button", { name: "Fan out to 2" }));
    await waitFor(() => expect(sent(h).filter((c) => c[0] === "session.start")).toHaveLength(2));
    expect(sent(h)[0]).toEqual(["group.create", { kind: "fanout", goal: "Login page:", branch: "mirante/login-page" }]);
    expect(sent(h).filter((c) => c[0] === "task.create").map((c) => c[1])).toEqual([
      { repo: "/repos/shop", agent: "claude", branch: "", goal: "add tests\n\nPart of: Login page:", title: "add tests", group: "g1" },
      { repo: "/repos/shop", agent: "claude", branch: "", goal: "fix the CSS\n\nPart of: Login page:", title: "fix the CSS", group: "g1" },
    ]);
  });

  it("a child that cannot be made is named; the others are still made and started", async () => {
    const h = setup({
      "group.create": (p: Record<string, unknown>) => group("compare", String(p.branch)),
      "task.create": (p: Record<string, unknown>) => (p.agent === "codex" ? rpcError(RpcCode.INVALID_PARAMS, "codex is not installed") : kid(p)),
      "session.start": { boot: "booting" },
    });
    fireEvent.change(screen.getByLabelText("Goal"), { target: { value: "@claude @codex fix login" } });
    await userEvent.click(screen.getByRole("button", { name: "Dispatch" }));
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("codex not created: codex is not installed"));
    expect(sent(h).filter((c) => c[0] === "session.start")).toHaveLength(1);
  });

  it("more than 8 children is refused with why, before anything is made", async () => {
    const h = setup({ "group.create": group("compare", "x") });
    fireEvent.change(screen.getByLabelText("Goal"), { target: { value: "@claude ×9 fix login" } });
    await userEvent.click(screen.getByRole("button", { name: "Dispatch" }));
    expect(screen.getByRole("alert")).toHaveTextContent("At most 8");
    expect(sent(h)).toEqual([]);
  });
});

describe("Home: attachments on a goal", () => {
  const view = (id: string, name: string) => ({ id, path: `/m/sessions/new/attachments/1-${name}`, name, kind: "file", bytes: 10, redacted: 0 });

  it("files picked before the task exists are held, uploaded after task.create and sent with session.start", async () => {
    const h = setup({
      "task.create": task("new", { branch: "mirante/fix" }),
      "attachment.import": (p: Record<string, unknown>) => view(`id-${String(p.path).split("/").pop()}`, String(p.path).split("/").pop()!),
      "attachment.put": view("id-shot", "shot.png"),
      "session.start": { boot: "booting" },
    });
    (h.env.pickFiles as ReturnType<typeof vi.fn>).mockResolvedValue(["/Users/me/trace.har"]);
    await userEvent.click(screen.getByRole("button", { name: "Attach files" }));
    await screen.findByText("trace.har");
    fireEvent.paste(screen.getByLabelText("Goal"), { clipboardData: { files: [new File([new Uint8Array([1])], "shot.png", { type: "image/png" })], getData: () => "" } });
    await screen.findByText("shot.png");
    // Nothing uploaded yet: there is no task to hold them.
    expect(sent(h).map((c) => c[0])).toEqual([]);
    await userEvent.type(screen.getByLabelText("Goal"), "fix the login");
    await userEvent.keyboard("{Meta>}{Enter}{/Meta}");
    await waitFor(() => expect(sent(h).map((c) => c[0])).toEqual(["task.create", "attachment.import", "attachment.put", "session.start"]));
    expect(sent(h)[1][1]).toEqual({ task: "new", path: "/Users/me/trace.har" });
    expect(sent(h)[2][1]).toMatchObject({ task: "new", name: "shot.png" });
    expect(sent(h)[3][1]).toEqual({ task: "new", prompt: "fix the login", attachments: ["id-trace.har", "id-shot"] });
    expect(screen.queryByRole("list", { name: "Attachments" })).toBeNull();
  });

  it("a file the daemon refuses is named; the session still starts with the rest", async () => {
    const h = setup({
      "task.create": task("new", { branch: "mirante/fix" }),
      "attachment.import": (p: Record<string, unknown>) =>
        String(p.path).endsWith("bad") ? rpcError(RpcCode.INVALID_PARAMS, "not a regular file") : view("ok", "good.txt"),
      "session.start": { boot: "booting" },
    });
    (h.env.pickFiles as ReturnType<typeof vi.fn>).mockResolvedValue(["/Users/me/bad", "/Users/me/good.txt"]);
    await userEvent.click(screen.getByRole("button", { name: "Attach files" }));
    await screen.findByText("good.txt");
    await userEvent.type(screen.getByLabelText("Goal"), "fix");
    await userEvent.keyboard("{Meta>}{Enter}{/Meta}");
    await waitFor(() => expect(sent(h).map((c) => c[0])).toContain("session.start"));
    expect(sent(h).find(([m]) => m === "session.start")?.[1]).toEqual({ task: "new", prompt: "fix", attachments: ["ok"] });
    expect(await screen.findByText(/Not attached to mirante\/fix: Could not attach bad: not a regular file/)).toBeInTheDocument();
  });
});

describe("where a dispatched task runs", () => {
  const wip = { branch: "feature/checkout", default_branch: "main", detached: false, changed: 380, untracked: 12 };
  const where = () => screen.getByRole("group", { name: "Where" });

  it("a checkout with work in progress highlights working in place, says why, and stays a new worktree until picked", async () => {
    const h = setup({ "repo.state": wip, "task.create": task("new"), "session.start": { boot: "booting" } });
    await userEvent.type(screen.getByLabelText("Goal"), "keep going");
    const inPlace = () => within(where()).getByRole("button", { name: "Work in place" });
    await waitFor(() => expect(inPlace()).toHaveAccessibleDescription("Suggested: on feature/checkout with 392 uncommitted files"));
    expect(where()).toHaveTextContent("Suggested: on feature/checkout with 392 uncommitted files");
    expect(inPlace()).toHaveClass("suggested");
    // The suggestion never flips the choice: New worktree stays until the person picks.
    expect(inPlace()).toHaveAttribute("aria-pressed", "false");
    expect(within(where()).getByRole("button", { name: "New worktree" })).toHaveAttribute("aria-pressed", "true");
    expect(h.calls).toContainEqual(["repo.state", { repo: "/repos/shop" }]);
    await userEvent.click(inPlace());
    expect(inPlace()).toHaveAttribute("aria-pressed", "true");
    // The branch shown is the checkout's own; no auto-named branch.
    expect(screen.queryByText("mirante/keep-going")).toBeNull();
    await userEvent.click(screen.getByLabelText("Goal"));
    await userEvent.keyboard("{Meta>}{Enter}{/Meta}");
    await waitFor(() => expect(sent(h)[0]?.[1]).toEqual({ repo: "/repos/shop", agent: "claude", branch: "", goal: "keep going", place: "in_place" }));
  });

  it("Enter right as the checkout's state arrives still sends a new worktree", async () => {
    let release: (v: unknown) => void = () => {};
    const slow = new Promise((r) => (release = r));
    const h = setup({ "repo.state": () => slow, "task.create": task("new"), "session.start": { boot: "booting" } });
    await userEvent.type(screen.getByLabelText("Goal"), "keep going");
    await waitFor(() => expect(h.calls.some(([m]) => m === "repo.state")).toBe(true));
    await act(async () => release(wip));
    await userEvent.keyboard("{Meta>}{Enter}{/Meta}");
    await waitFor(() => expect(sent(h)[0]?.[1]).toMatchObject({ repo: "/repos/shop", branch: "mirante/keep-going" }));
    expect(sent(h)[0]?.[1]).not.toHaveProperty("place");
  });

  it("the person's pick sticks for that repo across a switch to another and back", async () => {
    const h = makeEnv({ "repo.state": (p: Record<string, unknown>) => (p.repo === "/repos/shop" ? wip : { ...wip, branch: "main", changed: 0, untracked: 0 }) });
    h.load([]);
    h.env.storage.setItem(REPOS_KEY, JSON.stringify(["/repos/shop", "/repos/api"]));
    renderWith(h.env, <Harness env={h.env} registry={["/repos/shop", "/repos/api"]} />);
    await userEvent.type(screen.getByLabelText("Goal"), "x");
    const inPlace = () => within(where()).getByRole("button", { name: "Work in place" });
    await waitFor(() => expect(inPlace()).toHaveClass("suggested"));
    await userEvent.click(inPlace());
    const pick = async (name: RegExp) => {
      await userEvent.click(repoChip());
      await userEvent.click(within(screen.getByRole("listbox", { name: "Projects" })).getByRole("option", { name }));
    };
    await pick(/api/);
    await waitFor(() => expect(h.calls.some(([m, p]) => m === "repo.state" && p.repo === "/repos/api")).toBe(true));
    await waitFor(() => expect(within(where()).getByRole("button", { name: "New worktree" })).toHaveAttribute("aria-pressed", "true"));
    await userEvent.click(within(where()).getByRole("button", { name: "New worktree" }));
    await pick(/shop/);
    await waitFor(() => expect(inPlace()).toHaveAttribute("aria-pressed", "true"));
  });

  it("a Codex task in place on a checkout with repo memory is warned about before sending", async () => {
    setup({ "repo.state": { ...wip, mirante_memory: true } });
    await userEvent.type(screen.getByLabelText("Goal"), "@codex keep going");
    const inPlace = () => within(where()).getByRole("button", { name: "Work in place" });
    await waitFor(() => expect(inPlace()).toHaveClass("suggested"));
    expect(where()).not.toHaveTextContent(".mirante/");
    await userEvent.click(inPlace());
    expect(within(where()).getByRole("status")).toHaveTextContent(
      "Codex can write this checkout's .mirante/ memory without asking: notes it writes there show as unreviewed.",
    );
    // Claude in place has a deny rule there: no warning.
    await userEvent.clear(screen.getByLabelText("Goal"));
    await userEvent.type(screen.getByLabelText("Goal"), "@claude keep going");
    expect(where()).not.toHaveTextContent(".mirante/");
  });

  it("a new worktree starts from the base picked: the current branch by name, or the default", async () => {
    const h = setup({ "repo.state": wip, "task.create": task("new"), "session.start": { boot: "booting" } });
    await userEvent.type(screen.getByLabelText("Goal"), "try a fix");
    await waitFor(() => expect(within(where()).getByRole("button", { name: "Work in place" })).toHaveClass("suggested"));
    expect(within(where()).getByRole("button", { name: "New worktree" })).toHaveAttribute("aria-pressed", "true");
    const base = within(where()).getByRole("combobox", { name: "Base branch" });
    expect(within(base).getAllByRole("option").map((o) => o.textContent)).toEqual(["feature/checkout", "main"]);
    expect(base).toHaveValue("feature/checkout");
    await userEvent.selectOptions(base, "main");
    await userEvent.click(screen.getByLabelText("Goal"));
    await userEvent.keyboard("{Meta>}{Enter}{/Meta}");
    await waitFor(() =>
      expect(sent(h)[0]?.[1]).toEqual({ repo: "/repos/shop", agent: "claude", branch: "mirante/try-a-fix", goal: "try a fix", base: "main" }),
    );
  });

  it("a checkout another task holds is a new worktree, and the holder is named", async () => {
    setup({ "repo.state": { ...wip, in_place_task: "a" } }, [task("a", { title: "Fix the cart", placement: "in_place" })]);
    await userEvent.type(screen.getByLabelText("Goal"), "more");
    await waitFor(() => expect(where()).toHaveTextContent("“Fix the cart” already works in place in this checkout."));
    expect(within(where()).getByRole("button", { name: "Work in place" })).toBeDisabled();
    expect(within(where()).getByRole("button", { name: "New worktree" })).toHaveAttribute("aria-pressed", "true");
  });

  it("a detached checkout cannot work in place; with no state the default stays a worktree from HEAD", async () => {
    const h = setup({ "repo.state": { ...wip, branch: null, detached: true }, "task.create": task("new"), "session.start": { boot: "booting" } });
    await userEvent.type(screen.getByLabelText("Goal"), "x");
    await waitFor(() => expect(within(where()).getByRole("button", { name: "Work in place" })).toBeDisabled());
    expect(where()).toHaveTextContent("detached HEAD");
    await userEvent.keyboard("{Meta>}{Enter}{/Meta}");
    await waitFor(() => expect(sent(h)[0]?.[1]).toMatchObject({ base: "HEAD", branch: "mirante/x" }));
    expect(sent(h)[0]?.[1]).not.toHaveProperty("place");
  });

  it("a reply for a repo no longer targeted is dropped", async () => {
    let release: (v: unknown) => void = () => {};
    const slow = new Promise((r) => (release = r));
    const h = makeEnv({ "repo.state": (p: Record<string, unknown>) => (p.repo === "/repos/shop" ? slow : { ...wip, changed: 0, untracked: 0, branch: "main" }) });
    h.load([]);
    h.env.storage.setItem(REPOS_KEY, JSON.stringify(["/repos/shop", "/repos/api"]));
    renderWith(h.env, <Harness env={h.env} registry={["/repos/shop", "/repos/api"]} />);
    await userEvent.type(screen.getByLabelText("Goal"), "x");
    await waitFor(() => expect(h.calls.some(([m, p]) => m === "repo.state" && p.repo === "/repos/shop")).toBe(true));
    await userEvent.click(repoChip());
    await userEvent.click(within(screen.getByRole("listbox", { name: "Projects" })).getByRole("option", { name: /api/ }));
    await waitFor(() => expect(h.calls.some(([m, p]) => m === "repo.state" && p.repo === "/repos/api")).toBe(true));
    await act(async () => release(wip));
    expect(within(where()).getByRole("button", { name: "New worktree" })).toHaveAttribute("aria-pressed", "true");
    expect(where()).not.toHaveTextContent("Suggested");
  });
});

describe("Home: tasks that work in place", () => {
  it("cards and rows carry a small in-place marker", () => {
    setup({}, [task("a", { status: "working", placement: "in_place" }), task("b", { status: "idle", placement: "in_place" }), task("c", { status: "working" })]);
    expect(within(screen.getByRole("article", { name: /feat\/a/ })).getByText("in place")).toBeInTheDocument();
    expect(within(screen.getByRole("article", { name: /feat\/b/ })).getByText("in place")).toBeInTheDocument();
    expect(within(screen.getByRole("article", { name: /feat\/c/ })).queryByText("in place")).toBeNull();
  });
});
