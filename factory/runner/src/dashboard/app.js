"use strict";

const el = id => document.getElementById(id);
const token = location.hash.slice(1) || history.state?.token;
if (location.hash) history.replaceState({token}, "", "/");

const themeButtons = el("theme").querySelectorAll("button");
const themeKey = "open-factory.theme";
function setTheme(theme) {
  document.documentElement.dataset.theme = theme;
  for (const button of themeButtons) {
    button.setAttribute("aria-pressed", String(button.value === theme));
  }
}
try {
  if (localStorage.getItem(themeKey) === "light") setTheme("light");
} catch {
  // Storage can be blocked in a private browser.
}
for (const button of themeButtons) {
  button.onclick = () => {
    setTheme(button.value);
    try {
      localStorage.setItem(themeKey, button.value);
    } catch {
      // The current page still uses the selected theme.
    }
  };
}

const labels = {
  pending: "Needs review", approved: "Approved", revision_requested: "Changes requested",
  stopped: "Stopped", no_plan: "No plan saved", retired: "Retired", planning: "Planning",
  implementing: "Implementing", staged: "Changes staged", started: "Check status",
  simulated: "Simulation", continued: "In terminal"
};
let data, selected, currentPlan, timer, submittedTask;
let sending = false;
let generation = 0;

function message(id, text) {
  el(id).hidden = !text;
  el(id).textContent = text || "";
}

function connection(online) {
  el("connection").classList.toggle("connected", online);
  el("connection").textContent = online ? "Local" : "Disconnected";
}

function disconnect() {
  connection(false);
  clearTimeout(timer);
  data = null;
  currentPlan = null;
  show(null);
  el("runs").replaceChildren();
  message("job", "");
}

async function api(path, payload) {
  const options = {
    headers: {Authorization: "Bearer " + token}, cache: "no-store", redirect: "error"
  };
  if (payload) {
    options.method = "POST";
    options.headers["Content-Type"] = "application/json";
    options.body = JSON.stringify(payload);
  }
  let response;
  try {
    response = await fetch("/api" + path, options);
  } catch {
    connection(false);
    throw new Error("Lost connection. Reopen the private dashboard link and check the plan history before retrying.");
  }
  if (response.status === 401) {
    disconnect();
    throw new Error("Open the complete private link printed by factory dashboard.");
  }
  if (response.status === 412) disconnect();
  if (!response.ok) {
    const details = await response.json().catch(() => ({}));
    const error = new Error(details.error || "Could not complete the request. Refresh the plan history before retrying.");
    error.status = response.status;
    throw error;
  }
  connection(true);
  return response.json();
}

function show(page) {
  for (const id of ["assignment", "review", "waiting"]) el(id).hidden = id !== page;
}

function setBadge(badge, state) {
  badge.className = "badge";
  badge.dataset.state = state;
  badge.textContent = labels[state] || state;
}

function showIssue(id, issue) {
  const container = el(id);
  container.replaceChildren();
  container.hidden = !issue;
  if (!issue) return;
  const link = document.createElement("a");
  link.className = "issue-link";
  link.textContent = issue.label;
  link.href = issue.url;
  link.target = "_blank";
  link.rel = "noopener noreferrer";
  container.append(link);
}

const issueInput = el("issue");
const issueHint = el("issue-hint");
const issueHelp = issueHint.textContent;
let fetchedIssue = null;
let issueGeneration = 0;
let fetchingIssue = false;
let confirmingDraft = false;

function clearIssue(hint = issueHelp) {
  ++issueGeneration;
  fetchingIssue = false;
  fetchedIssue = null;
  issueInput.removeAttribute("aria-invalid");
  issueHint.classList.remove("invalid");
  issueHint.textContent = hint;
  el("ticket-preview").hidden = true;
  el("fetch-issue").textContent = "Fetch ticket";
  updateButtons();
}

function displayIssue(ticket) {
  fetchedIssue = ticket;
  showIssue("ticket-link", ticket.issue);
  el("ticket-title").textContent = ticket.title || ticket.issue.label;
  el("ticket-description").textContent = ticket.description || "No description provided.";
  el("ticket-preview").hidden = false;
  issueInput.value = ticket.issue.url;
  issueHint.textContent = "Ticket fetched. Review the details below.";
  el("fetch-issue").textContent = "Refresh ticket";
}

async function previewIssue() {
  message("error", "");
  const value = issueInput.value.trim();
  if (!value || !issueInput.checkValidity()) {
    issueInput.reportValidity();
    return;
  }
  const version = ++issueGeneration;
  fetchingIssue = true;
  fetchedIssue = null;
  el("ticket-preview").hidden = true;
  issueInput.removeAttribute("aria-invalid");
  issueHint.classList.remove("invalid");
  issueHint.textContent = "Fetching ticket details…";
  el("fetch-issue").textContent = "Fetching…";
  updateButtons();
  try {
    const ticket = await api("/issue", value);
    if (version !== issueGeneration) return;
    displayIssue(ticket);
  } catch (error) {
    if (version !== issueGeneration) return;
    issueInput.setAttribute("aria-invalid", "true");
    issueHint.classList.add("invalid");
    issueHint.textContent = error.message;
    el("fetch-issue").textContent = "Fetch ticket";
  } finally {
    if (version === issueGeneration) {
      fetchingIssue = false;
      updateButtons();
    }
  }
}
issueInput.oninput = () => clearIssue();
el("fetch-issue").onclick = previewIssue;

function renderHistory() {
  el("runs").replaceChildren(...data.runs.map(run => {
    const button = document.createElement("button");
    button.className = "run";
    button.setAttribute("aria-current", String(selected === run.id));
    const title = document.createElement("strong");
    title.textContent = run.issue?.label || run.repository.split("/").pop();
    const subtitle = document.createElement("small");
    const context = run.issue ? run.repository : run.repository.split("/").slice(0, -1).join("/");
    subtitle.textContent = context + " · " + run.id.slice(0, 8);
    const badge = document.createElement("span");
    setBadge(badge, data.busy && run.id === data.active ? data.activity : run.implementation || run.state);
    const time = document.createElement("time");
    time.dateTime = run.created.replace(" ", "T") + "Z";
    time.textContent = new Date(time.dateTime).toLocaleDateString("en-AU", {day:"numeric", month:"short"});
    button.append(title, subtitle, badge, time);
    button.onclick = () => select(run.id);
    return button;
  }));
}

function showReview(plan) {
  currentPlan = plan;
  show("review");
  el("target").textContent = plan.repository + (plan.workflow ? "" : " · Review only");
  showIssue("linked-issue", plan.issue);
  setBadge(el("status"), plan.implementation || plan.state);
  for (const key of ["base", "digest", "checkout"]) el(key).textContent = plan[key];
  el("run").textContent = plan.id;
  el("revision").textContent = "Revision " + plan.revision;
  // Repository names, agent output and user input are always plain text.
  el("plan").textContent = plan.text;
  el("previous").hidden = !plan.feedback;
  el("notes").textContent = plan.feedback;
  const pending = plan.state === "pending";
  const changes = plan.state === "revision_requested";
  el("decisions").hidden = !changes && !pending;
  el("revision-form").hidden = true;
  el("feedback").value = "";
  el("approve").hidden = el("change").hidden = !pending;
  el("replacement").hidden = !changes || !plan.canRevise;
  el("implementation").hidden = !plan.canImplement;
  el("handoff").hidden = plan.state !== "approved" || !plan.workflow || plan.canImplement;
  const staged = plan.implementation === "staged";
  el("next-step").textContent = staged ? "Verify in your terminal" : "Continue in your terminal";
  el("next-hint").textContent = staged
    ? "Inspect the diff and proposed commands before authorising any checks."
    : "Check the current workflow before starting another step.";
  el("command").textContent = (staged ? "factory verify " : "factory resume ") + plan.id;
  const outcome = {
    approved: plan.canImplement ? "Plan approved. Implementation is paused until you confirm." : "Plan approved.",
    staged: "Changes staged in the isolated checkout. Your original checkout is unchanged.",
    started: "Implementation started without a saved result. Inspect the checkout before continuing.",
    simulated: "This run is a simulation. Start a separate workflow for a live change.",
    continued: "This change has progressed beyond implementation.",
    pending: "Approval covers only this revision. Implementation is a separate step.",
    stopped: "This run is closed. Its plan and decisions are saved locally.",
    revision_requested: plan.canRevise
      ? "Feedback saved. A new draft will need your approval."
      : "Check the run in your terminal. To supply a replacement, use factory revise " + plan.id + " --plan FILE."
  };
  el("outcome").textContent = outcome[plan.implementation || plan.state];
}

async function renderPage(version) {
  if (!selected) return show("assignment");
  const run = data.runs.find(item => item.id === selected);
  const working = data.busy && (selected === "drafting" || data.active === selected);
  if (working || !run || ["retired", "no_plan"].includes(run.state)) {
    currentPlan = null;
    show("waiting");
    showIssue("waiting-issue", run?.issue);
    const implementing = working && data.activity === "implementing";
    if (implementing) {
      el("waiting-title").textContent = "Implementing your plan";
      el("waiting-text").textContent = "The runner is preparing an isolated checkout for " + run.repository +
        ". The coding agent’s changes will be staged there for review.";
    } else if (working) {
      el("waiting-title").textContent = "Drafting your plan";
      el("waiting-text").textContent = "The planner is working in a separate checkout. Your plan will open here when it’s ready.";
    } else {
      const retired = run?.state === "retired";
      el("waiting-title").textContent = retired ? "Retired run" : "No plan saved";
      el("waiting-text").textContent = retired ? "Start a new task to revisit this work."
        : "Check that the planner has stopped and inspect its checkout before starting another attempt.";
    }
    message("waiting-id", run && "factory status " + run.id);
    return;
  }
  const plan = await api("/runs/" + selected);
  if (version === generation && plan.version !== currentPlan?.version) showReview(plan);
}

function updateButtons() {
  el("new").disabled = !data || sending;
  issueInput.disabled = repo.disabled = sending;
  el("draft").disabled = sending || confirmingDraft || fetchingIssue || !fetchedIssue || data?.busy || !data?.repositories.length;
  el("fetch-issue").disabled = sending || fetchingIssue;
  for (const button of el("review").querySelectorAll("button")) button.disabled = sending;
  el("implement").disabled = el("replacement").disabled = sending || data?.busy;
}

async function refresh() {
  const version = ++generation;
  clearTimeout(timer);
  message("error", "");
  try {
    const snapshot = await api("");
    if (version !== generation) return;
    data = snapshot;
    el("profile").textContent = data.profile;
    el("usage").textContent = data.profile === "enterprise"
      ? "Codex plans first, with Claude Code as fallback. Planning may use credits."
      : "OpenCode uses verified free models. Use personal repositories and non-work data only.";
    const count = data.repositories.length;
    el("registry").textContent = count
      ? count + (count === 1 ? " registered repository" : " registered repositories")
      : "Register a checkout and run factory init before assigning a task.";
    if (selected === undefined) selected = data.busy ? "drafting" : null;
    if (selected === "drafting" && data.active) selected = data.active;
    if (selected === "drafting" && !data.busy) selected = null;
    // Retain the draft on a failed launch without overwriting a new task.
    if (!data.busy && submittedTask) {
      if (data.error && !repo.value && !issueInput.value) {
        repo.value = submittedTask.repository;
        issueInput.value = submittedTask.issue;
        displayIssue(submittedTask.ticket);
      }
      submittedTask = null;
    }
    el("job").classList.toggle("failure", Boolean(data.error));
    const failure = data.error && (!data.active || selected === data.active) ? data.error : "";
    const background = data.activity === "implementing" ? "Implementation is in progress." : "A plan is being drafted.";
    message("job", failure || (data.busy && (!selected || selected !== data.active) && selected !== "drafting"
      ? background + " You can start another request when it finishes." : ""));
    renderHistory();
    await renderPage(version);
  } catch (error) {
    if (version !== generation) return;
    message("error", error.message);
  } finally {
    if (version === generation) {
      updateButtons();
      if (data?.busy) timer = setTimeout(refresh, 1500);
    }
  }
}

function select(id) {
  if (sending) return;
  selected = id;
  currentPlan = null;
  show(null);
  window.scrollTo(0, 0);
  refresh();
}

function confirmAction(question, explanation, label) {
  const dialog = el("confirm");
  el("question").textContent = question;
  el("explanation").textContent = explanation;
  el("proceed").textContent = label;
  el("proceed").classList.toggle("danger", label === "Stop run");
  return new Promise(resolve => {
    el("back").onclick = () => dialog.close("cancel");
    el("proceed").onclick = () => dialog.close("proceed");
    dialog.onclose = () => resolve(dialog.returnValue === "proceed");
    dialog.returnValue = "";
    dialog.showModal();
  });
}

async function submit(path, body, drafting = false) {
  if (sending) return;
  sending = true;
  ++generation;
  clearTimeout(timer);
  updateButtons();
  try {
    await api(path, body);
    if (path === "/plan") {
      submittedTask = {repository: repo.value, issue: issueInput.value, ticket: fetchedIssue};
      el("assignment").reset();
      clearIssue();
    }
    if (drafting) selected = "drafting";
    currentPlan = null;
    show(null);
    window.scrollTo(0, 0);
    await refresh();
  } catch (error) {
    if (path === "/plan" && error.status === 409) clearIssue("The ticket may have changed. Refresh it before drafting again.");
    message("error", error.message);
    el("error").scrollIntoView({block: "nearest"});
  } finally {
    sending = false;
    updateButtons();
  }
}

const repo = el("repository");
const choices = el("choices");
let highlighted = -1;
function closeChoices() {
  choices.hidden = true;
  repo.setAttribute("aria-expanded", "false");
  repo.removeAttribute("aria-activedescendant");
  highlighted = -1;
}
function choose(item) {
  repo.value = item.textContent;
  closeChoices();
}
function filterChoices() {
  closeChoices();
  if (!data) return;
  const match = repo.value.trim().toLowerCase();
  const names = data.repositories.filter(name => name.toLowerCase().includes(match));
  choices.replaceChildren(...names.map((name, index) => {
    const item = document.createElement("div");
    item.setAttribute("role", "option");
    item.id = "repository-" + index;
    item.textContent = name;
    item.onmousedown = event => event.preventDefault();
    item.onclick = () => choose(item);
    return item;
  }));
  if (!names.length) {
    const empty = document.createElement("div");
    empty.textContent = "No matching repositories";
    choices.append(empty);
  }
  choices.hidden = false;
  repo.setAttribute("aria-expanded", "true");
}
repo.onfocus = repo.oninput = repo.onclick = filterChoices;
repo.onblur = closeChoices;
repo.onkeydown = event => {
  if (event.key === "Escape" && !choices.hidden) {
    event.preventDefault();
    closeChoices();
  }
  if (!["ArrowDown", "ArrowUp", "Enter"].includes(event.key)) return;
  if (choices.hidden && event.key !== "Enter") filterChoices();
  if (choices.hidden) return;
  const items = choices.querySelectorAll("[role=option]");
  if (!items.length) return;
  event.preventDefault();
  if (event.key === "Enter") {
    if (highlighted >= 0 || items.length === 1) choose(items[Math.max(0, highlighted)]);
    return;
  }
  highlighted = event.key === "ArrowDown" ? (highlighted + 1) % items.length
    : highlighted <= 0 ? items.length - 1 : highlighted - 1;
  items.forEach((item, index) => item.setAttribute("aria-selected", String(index === highlighted)));
  repo.setAttribute("aria-activedescendant", items[highlighted].id);
  items[highlighted].scrollIntoView({block: "nearest"});
};

el("refresh").onclick = refresh;
el("new").onclick = () => select(null);
el("assignment").onsubmit = async event => {
  event.preventDefault();
  if (!data.repositories.includes(repo.value)) {
    message("error", "Select a registered repository from the list.");
    return repo.focus();
  }
  if (!fetchedIssue || fetchingIssue || confirmingDraft || sending) {
    message("error", "Fetch the ticket before drafting a plan.");
    return issueInput.focus();
  }
  const ticket = fetchedIssue;
  const input = {repository: repo.value, submission: data.submission, issue: ticket.issue.url, version: ticket.version};
  confirmingDraft = true;
  updateButtons();
  try {
    if (await confirmAction("Draft this plan?", "The planner can read " + input.repository +
      " and will receive the title and description of " + ticket.issue.label +
      ". The ticket stays unchanged. " + el("usage").textContent, "Draft plan")) {
      await submit("/plan", input, true);
    }
  } finally {
    confirmingDraft = false;
    updateButtons();
  }
};

async function decide(decision, feedback) {
  const {version, id, revision, repository} = currentPlan;
  if (decision === "approve" && !await confirmAction("Approve revision " + revision + "?",
    "This records approval for " + repository + ". Implementation stays paused.", "Approve plan")) return;
  if (decision === "stop" && !await confirmAction("Stop this run?",
    "This permanently closes the run for " + repository + ". Its history stays on this machine.", "Stop run")) return;
  await submit("/runs/" + id + "/decision", {version, decision, feedback});
}
el("approve").onclick = () => decide("approve");
el("implement").onclick = async () => {
  const {version, id, revision, repository, base} = currentPlan;
  const submission = data.submission;
  const agent = data.profile === "enterprise"
    ? "Codex runs first, with Claude Code as fallback. This may use credits."
    : "OpenCode uses verified free models.";
  if (await confirmAction("Implement revision " + revision + "?",
    "Prepare an isolated checkout of " + repository + " at " + base.slice(0, 12) +
    " and run the coding agent. " + agent + " The runner will stage the patch and pause before verification.",
    "Implement plan")) {
    await submit("/runs/" + id + "/implement", {version, submission});
  }
};
el("stop").onclick = () => decide("stop");
el("change").onclick = () => {
  el("decisions").hidden = true;
  el("revision-form").hidden = false;
  el("feedback").focus();
};
el("cancel").onclick = () => {
  el("revision-form").hidden = true;
  el("decisions").hidden = false;
  el("change").focus();
};
el("revision-form").onsubmit = event => {
  event.preventDefault();
  decide("revise", el("feedback").value);
};
el("replacement").onclick = async () => {
  const {version, id, ticketVersion} = currentPlan;
  const submission = data.submission;
  const details = ticketVersion ? "The runner will fetch the latest ticket requirements. " : "";
  if (await confirmAction("Draft a revised plan?",
    details + "The planner receives the saved plan, your feedback and any reviewed patch. " + el("usage").textContent,
    "Draft revision")) {
    await submit("/runs/" + id + "/revise", {version, submission}, true);
  }
};
refresh();
