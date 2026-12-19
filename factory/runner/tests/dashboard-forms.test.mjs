// Run the dashboard event handlers with local responses and no browser dependencies.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { setImmediate as settled } from "node:timers/promises";
import { runInNewContext } from "node:vm";

const asset = name => readFileSync(new URL("../src/dashboard/" + name, import.meta.url), "utf8");
const html = asset("index.html");
const script = asset("app.js");
const repository = "github/acme/demo";

function element(tag = "") {
  return {
    tag, children: [], value: "", dataset: {}, classList: { add() {}, remove() {}, toggle() {} },
    setAttribute() {}, removeAttribute() {}, focus() {}, scrollIntoView() {},
    select() { this.selectedText = this.value; },
    checkValidity: () => true,
    querySelectorAll(name) {
      return this.children.flatMap(child => child.tag === name ? [child] : child.querySelectorAll(name));
    },
    append(...items) { this.children.push(...items); },
    replaceChildren(...items) { this.children = items; },
  };
}

async function dashboard({ profile = "enterprise", decisionStatus = 400, onDecision, clipboard } = {}) {
  const ui = Object.fromEntries(Array.from(html.matchAll(/\bid="([^"]+)"/g), ([, id]) => [id, element()]));
  const runs = ["one", "two"].map(id => ({
    id, repository, version: id, digest: "digest-" + id, state: "pending", revision: 1, created: "2026-01-01 00:00:00",
  }));
  const snapshot = { profile, repositories: [repository], runs, busy: false };
  const timers = new Set();
  const responses = new Map([
    ["/api", snapshot],
    ["/api/issue", { issue: { label: "acme/demo#1", url: "https://github.com/acme/demo/issues/1" } }],
    ...runs.map(run => ["/api/runs/" + run.id, run]),
  ]);
  runInNewContext(script, {
    document: { getElementById: id => ui[id], createElement: element },
    navigator: { clipboard },
    location: { hash: "" }, history: {}, window: { scrollTo() {} },
    setTimeout(callback) {
      const timer = { callback };
      timers.add(timer);
      return timer;
    },
    clearTimeout: timer => timers.delete(timer),
    fetch: async (path, options) => {
      if (path.endsWith("/decision")) {
        if (onDecision) return onDecision(JSON.parse(options.body));
        if (decisionStatus === 413) return new Response("Request body too large", { status: 413 });
        return Response.json({ error: "Check feedback" }, { status: decisionStatus });
      }
      if (!responses.has(path)) throw new Error("Unexpected request");
      if (typeof responses.get(path) === "function") return responses.get(path)();
      return Response.json(responses.get(path));
    },
  });
  await settled();
  assert.equal(ui.error.textContent, "");
  assert.equal(ui["refresh-error"].textContent, "");
  const open = async index => {
    ui.runs.children[index].onclick();
    await settled();
    assert.equal(ui.error.textContent, "");
    assert.equal(ui["refresh-error"].textContent, "");
    assert.equal(ui.run.textContent, runs[index].id);
  };
  const poll = async () => {
    assert.equal(timers.size, 1, "expected one scheduled progress update");
    const [timer] = timers;
    timers.delete(timer);
    await timer.callback();
  };
  return { ui, runs, open, snapshot, poll, timers, responses };
}

function type(field, text) {
  field.value = text;
  field.oninput();
}

test("the ticket field only offers trackers available to the current profile", async () => {
  const enterprise = await dashboard();
  assert.equal(enterprise.ui["issue-label"].textContent, "Jira ticket or GitHub issue");
  const personal = await dashboard({ profile: "experiment" });
  assert.equal(personal.ui["issue-label"].textContent, "Personal GitHub issue");
  assert.equal(personal.ui.issue.placeholder, "Paste a GitHub issue URL");
});

test("drafting requires both a fetched ticket and a registered repository", async () => {
  const { ui } = await dashboard();
  type(ui.issue, "https://github.com/acme/demo/issues/1");
  await ui["fetch-issue"].onclick();
  assert.equal(ui.draft.disabled, true);
  type(ui.repository, "unknown");
  assert.equal(ui.draft.disabled, true);
  type(ui.repository, "acme");
  assert.equal(ui.draft.disabled, true);
  ui.choices.children[0].onclick();
  assert.equal(ui.draft.disabled, false);
  type(ui.repository, "");
  assert.equal(ui.draft.disabled, true);
  type(ui.repository, repository);
  assert.equal(ui.draft.disabled, false);
  type(ui.issue, "");
  assert.equal(ui.draft.disabled, true);
});

test("feedback follows only its own plan version across navigation", async () => {
  const { ui, runs, open } = await dashboard();
  await open(0);
  ui.change.onclick();
  type(ui.feedback, "First draft");
  await open(1);
  assert.equal(ui.feedback.value, "");
  ui.change.onclick();
  type(ui.feedback, "Second draft");
  await open(0);
  assert.equal(ui["revision-form"].hidden, false);
  assert.equal(ui.feedback.value, "First draft");
  await open(0);
  assert.equal(ui.feedback.value, "First draft");
  runs[1].version = "revised";
  await open(1);
  assert.equal(ui["revision-form"].hidden, true);
  assert.equal(ui.feedback.value, "");
});

test("a conflicting decision leaves the rejected notes available separately after polling", async () => {
  const { ui, runs, open, snapshot, poll } = await dashboard({ decisionStatus: 409 });
  Object.assign(snapshot, { busy: true, active: "two", activity: "planning" });
  await open(0);
  ui.change.onclick();
  type(ui.feedback, "My unsaved notes");
  Object.assign(runs[0], { version: "decided", state: "revision_requested", feedback: "Other tab" });
  ui["revision-form"].onsubmit({ preventDefault() {} });
  await settled();
  snapshot.busy = false;
  await poll();
  assert.equal(ui.notes.textContent, "Other tab");
  assert.equal(ui["revision-form"].hidden, true);
  assert.equal(ui.feedback.value, "");
  const [notes] = ui.recovery.querySelectorAll("textarea");
  assert.equal(notes.value, "My unsaved notes");
  assert.equal(notes.readOnly, true);
  await ui.recovery.querySelectorAll("button").find(button => button.textContent === "Copy notes").onclick();
  assert.equal(notes.selectedText, "My unsaved notes");
  await open(1);
  assert.equal(ui.recovery.hidden, true);
  await open(0);
  assert.equal(ui.recovery.hidden, false);
  ui.recovery.querySelectorAll("button").find(button => button.textContent === "Discard").onclick();
  await open(0);
  assert.equal(ui.recovery.hidden, true);
});

test("submitting the new revision sends only its own feedback and keeps older notes", async () => {
  const decisions = [];
  const copied = [];
  const { ui, runs, open } = await dashboard({
    clipboard: { writeText: text => copied.push(text) },
    onDecision(body) {
      decisions.push(body);
      Object.assign(runs[0], { version: "saved", state: "revision_requested", feedback: body.feedback });
      return Response.json({});
    },
  });
  await open(0);
  ui.change.onclick();
  type(ui.feedback, "First revision notes");
  Object.assign(runs[0], { version: "new", revision: 2 });
  await open(0);
  await ui.recovery.querySelectorAll("button").find(button => button.textContent === "Copy notes").onclick();
  assert.deepEqual(copied, ["First revision notes"]);
  ui.change.onclick();
  assert.equal(ui.feedback.value, "");
  assert.equal(ui["save-feedback"].disabled, true);
  type(ui.feedback, "New feedback");
  ui["revision-form"].onsubmit({ preventDefault() {} });
  await settled();
  assert.deepEqual(decisions, [{ version: "new", decision: "revise", feedback: "New feedback" }]);
  assert.equal(ui.notes.textContent, "New feedback");
  assert.deepEqual(ui.recovery.querySelectorAll("textarea").map(field => field.value), ["First revision notes"]);
});

test("feedback errors stay in the editor and clear on edit or cancellation", async () => {
  const { ui, open } = await dashboard();
  await open(0);
  ui.change.onclick();
  type(ui.feedback, "   ");
  assert.equal(ui["save-feedback"].disabled, true);
  for (const text of ["First attempt", "Second attempt"]) {
    type(ui.feedback, text);
    assert.equal(ui["feedback-error"].hidden, true);
    assert.equal(ui["save-feedback"].disabled, false);
    ui["revision-form"].onsubmit({ preventDefault() {} });
    await settled();
    assert.equal(ui["feedback-error"].textContent, "Check feedback");
    assert.equal(ui.feedback.value, text);
  }
  ui.cancel.onclick();
  assert.equal(ui["feedback-error"].hidden, true);
  assert.equal(ui.error.hidden, true);
  await open(0);
  assert.equal(ui.feedback.value, "");
  assert.equal(ui["revision-form"].hidden, true);
});

test("a validation error follows its rejected draft until the text or revision changes", async () => {
  const { ui, open, runs } = await dashboard();
  await open(0);
  ui.change.onclick();
  type(ui.feedback, "Add a\u00a0retry test");
  ui["revision-form"].onsubmit({ preventDefault() {} });
  await settled();
  await open(1);
  assert.equal(ui["feedback-error"].hidden, true);
  await open(0);
  assert.equal(ui["feedback-error"].textContent, "Check feedback");
  type(ui.feedback, "Add a retry test");
  await open(0);
  assert.equal(ui["feedback-error"].hidden, true);
  ui["revision-form"].onsubmit({ preventDefault() {} });
  await settled();
  runs[0].version = "revised";
  await open(0);
  assert.equal(ui["feedback-error"].hidden, true);
  assert.equal(ui.feedback.value, "");
});

test("oversized feedback shows the size limit inline and clears on cancel", async () => {
  const { ui, open } = await dashboard({ decisionStatus: 413 });
  await open(0);
  ui.change.onclick();
  const log = "x".repeat(256 * 1024);
  type(ui.feedback, log);
  ui["revision-form"].onsubmit({ preventDefault() {} });
  await settled();
  assert.match(ui["feedback-error"].textContent, /64 KiB/);
  assert.equal(ui.error.hidden, true);
  assert.equal(ui.feedback.value, log);
  ui.cancel.onclick();
  await open(0);
  assert.equal(ui.error.hidden, true);
  assert.equal(ui["feedback-error"].hidden, true);
  assert.equal(ui.feedback.value, "");
});

for (const decisionStatus of [400, 409]) {
  test(`a rejected save (${decisionStatus}) keeps tracking another run until it finishes`, async () => {
    const { ui, open, snapshot, poll, timers } = await dashboard({ decisionStatus });
    Object.assign(snapshot, { busy: true, active: "two", activity: "planning" });
    await open(0);
    assert.match(ui.job.textContent, /being drafted/);
    ui.change.onclick();
    type(ui.feedback, "Add a retry test");
    ui["revision-form"].onsubmit({ preventDefault() {} });
    await settled();

    const error = decisionStatus === 400 ? ui["feedback-error"] : ui.error;
    await poll();
    assert.equal(error.textContent, "Check feedback");
    snapshot.busy = false;
    await poll();
    assert.equal(ui.job.hidden, true);
    assert.equal(timers.size, 0);
    assert.equal(error.textContent, "Check feedback");
    assert.equal(ui.feedback.value, "Add a retry test");
  });
}

test("refreshing during a save cannot dismiss a later rejection on the next poll", async () => {
  let rejectSave;
  const response = new Promise(resolve => { rejectSave = resolve; });
  const { ui, open, snapshot, poll, timers } = await dashboard({ onDecision: () => response });
  Object.assign(snapshot, { busy: true, active: "two", activity: "planning" });
  await open(0);
  ui.change.onclick();
  type(ui.feedback, "Add a retry test");
  ui["revision-form"].onsubmit({ preventDefault() {} });
  await ui.refresh.onclick();
  rejectSave(Response.json({ error: "Cannot record this decision." }, { status: 409 }));
  await settled();
  assert.equal(ui.error.textContent, "Cannot record this decision.");
  await poll();
  assert.equal(ui.error.textContent, "Cannot record this decision.");
  snapshot.busy = false;
  await poll();
  assert.equal(ui.error.hidden, false);
  assert.equal(ui.job.hidden, true);
  assert.equal(timers.size, 0);
  await ui.refresh.onclick();
  assert.equal(ui.error.hidden, true);
  assert.equal(ui.feedback.value, "Add a retry test");
});

test("a transient history error clears independently of a rejected decision", async () => {
  const { ui, open, snapshot, poll, responses } = await dashboard({ decisionStatus: 409 });
  Object.assign(snapshot, { busy: true, active: "two", activity: "planning" });
  await open(0);
  ui.change.onclick();
  type(ui.feedback, "Retry once");
  ui["revision-form"].onsubmit({ preventDefault() {} });
  await settled();
  responses.delete("/api");
  await poll();
  assert.match(ui["refresh-error"].textContent, /Lost connection/);
  assert.equal(ui.error.textContent, "Check feedback");
  snapshot.busy = false;
  responses.set("/api", snapshot);
  await poll();
  assert.equal(ui["refresh-error"].hidden, true);
  assert.equal(ui.error.textContent, "Check feedback");
  assert.equal(ui.feedback.value, "Retry once");
});

function saveFeedback(ui, text) {
  ui.change.onclick();
  type(ui.feedback, text);
  ui["revision-form"].onsubmit({ preventDefault() {} });
  return settled();
}

const recovered = ui => ui.recovery.querySelectorAll("textarea");

for (const trigger of ["save", "poll", "ticket"]) {
  test(`a settings change during ${trigger} leaves all drafts available to copy`, async () => {
    const changed = () => Response.json({ error: "Factory settings changed. Restart the dashboard." }, { status: 412 });
    const { ui, open, responses, timers, snapshot, poll } = await dashboard({ onDecision: changed });
    if (trigger === "poll") Object.assign(snapshot, { busy: true, activity: "planning" });
    await open(0);
    ui.change.onclick();
    type(ui.feedback, "Keep the first draft");
    await open(1);
    ui.change.onclick();
    type(ui.feedback, "Keep the second draft");
    if (trigger === "save") {
      ui["revision-form"].onsubmit({ preventDefault() {} });
      await settled();
    } else if (trigger === "poll") {
      responses.set("/api", changed);
      await poll();
    } else {
      ui.new.onclick();
      await settled();
      responses.set("/api/issue", changed);
      type(ui.issue, "https://github.com/acme/demo/issues/1");
      await ui["fetch-issue"].onclick();
    }
    assert.match(ui.error.textContent, /settings changed/i);
    assert.equal(ui.runs.children[0].textContent, "History unavailable");
    assert.equal(ui.review.hidden, true);
    assert.equal(ui.new.disabled, true);
    assert.equal(timers.size, 0);
    assert.deepEqual(recovered(ui).map(field => field.value), ["Keep the first draft", "Keep the second draft"]);
    assert.ok(recovered(ui).every(field => field.readOnly));
    ui.recovery.querySelectorAll("button").find(button => button.textContent === "Discard").onclick();
    assert.deepEqual(recovered(ui).map(field => field.value), ["Keep the second draft"]);
  });
}

test("selection in recovered notes survives progress updates and the revised plan", async () => {
  const { ui, open, runs, snapshot, poll } = await dashboard();
  await open(0);
  ui.change.onclick();
  type(ui.feedback, "Copy this draft");
  Object.assign(snapshot, { busy: true, activity: "planning", active: "one" });
  await ui.refresh.onclick();
  const [field] = recovered(ui);
  await ui.recovery.querySelectorAll("button").find(button => button.textContent === "Copy notes").onclick();
  await poll();
  assert.equal(recovered(ui)[0], field);
  assert.equal(field.selectedText, "Copy this draft");
  Object.assign(runs[0], { revision: 2, version: "updated" });
  snapshot.busy = false;
  await poll();
  assert.equal(recovered(ui)[0], field);
  assert.equal(ui.feedback.value, "");
});

for (const busy of [false, true]) {
  test(`a lost reply is confirmed by saved feedback without resubmission (busy=${busy})`, async () => {
    let submissions = 0;
    const { ui, open, snapshot, runs } = await dashboard({
      onDecision() {
        submissions++;
        Object.assign(runs[0], { version: "decided", state: "revision_requested", feedback: "Retry\nonce" });
        throw new Error("Lost reply");
      },
    });
    await open(1);
    ui.change.onclick();
    type(ui.feedback, "Different draft");
    Object.assign(snapshot, { busy, active: "two", activity: "planning" });
    await open(0);
    await saveFeedback(ui, "  Retry\r\nonce  ");
    assert.equal(submissions, 1);
    assert.equal(ui.notes.textContent, "Retry\nonce");
    assert.equal(ui.recovery.hidden, true);
    assert.equal(ui.error.hidden, true);
    assert.equal(ui["refresh-error"].hidden, true);
    snapshot.busy = false;
    await open(1);
    assert.equal(ui.feedback.value, "Different draft");
  });
}

test("an uncertain save preserves notes when the saved text, revision or plan differs", async () => {
  for (const change of [{feedback: "Other tab"}, {revision: 2}, {digest: "different"}]) {
    const { ui, open, runs } = await dashboard({
      onDecision() {
        Object.assign(runs[0], { version: "decided", state: "revision_requested", feedback: "My draft" }, change);
        throw new Error("Lost reply");
      },
    });
    await open(0);
    await saveFeedback(ui, "My draft");
    await ui.refresh.onclick();
    assert.deepEqual(recovered(ui).map(field => field.value), ["My draft"]);
  }
});

for (const result of ["lost reply", "conflict"]) {
  test(`a ${result} followed by unavailable history checks the decision before retrying`, async () => {
    let submissions = 0;
    const { ui, open, runs, responses, snapshot } = await dashboard({
      onDecision() {
        submissions++;
        Object.assign(runs[0], { version: "saved", state: "stopped", feedback: "Important notes" });
        responses.delete("/api");
        if (result === "conflict") return Response.json({ error: "Stale plan" }, { status: 409 });
        throw new Error("Lost reply");
      },
    });
    await open(0);
    await saveFeedback(ui, "\u0085\uFEFFImportant notes\u0085");
    assert.match(ui["refresh-error"].textContent, /Lost connection/);
    assert.equal(ui["save-feedback"].textContent, "Check save status");
    await ui["revision-form"].onsubmit({ preventDefault() {} });
    assert.equal(ui["save-feedback"].textContent, "Check save status");
    responses.set("/api", snapshot);
    await ui["revision-form"].onsubmit({ preventDefault() {} });
    assert.equal(submissions, 1);
    assert.equal(ui.notes.textContent, "Important notes");
    assert.equal(ui.recovery.hidden, true);
    assert.equal(ui.error.hidden, true);
    assert.equal(ui["feedback-error"].hidden, true);
    assert.equal(ui["refresh-error"].hidden, true);
  });
}

test("editing unconfirmed feedback retains the status check and recovers only new text", async () => {
  for (const text of ["Original", "New notes"]) {
    let submissions = 0;
    const { ui, open, runs, responses, snapshot } = await dashboard({
      onDecision({ feedback }) {
        submissions++;
        Object.assign(runs[0], { version: "saved", state: "revision_requested", feedback });
        responses.delete("/api");
        throw new Error("Lost reply");
      },
    });
    await open(0);
    await saveFeedback(ui, "Original");
    for (const value of ["Original with edits", "", text]) {
      type(ui.feedback, value);
      assert.equal(ui["save-feedback"].textContent, "Check save status");
      assert.equal(ui["save-feedback"].disabled, false);
      assert.equal(ui.feedback.required, false);
    }
    responses.set("/api", snapshot);
    await ui["revision-form"].onsubmit({ preventDefault() {} });
    assert.equal(submissions, 1);
    assert.equal(ui.notes.textContent, "Original");
    assert.deepEqual(recovered(ui).map(field => field.value), text === "Original" ? [] : [text]);
  }
});

test("an unchanged pending plan allows an explicit retry after a failed status check", async () => {
  let submissions = 0;
  const { ui, open, runs, responses, snapshot } = await dashboard({
    onDecision({ feedback }) {
      if (++submissions === 1) {
        responses.delete("/api");
        throw new Error("Offline");
      }
      Object.assign(runs[0], { version: "saved", state: "revision_requested", feedback });
      return Response.json({});
    },
  });
  await open(0);
  await saveFeedback(ui, "Please include tests");
  assert.equal(ui["save-feedback"].textContent, "Check save status");
  responses.set("/api", snapshot);
  await ui["revision-form"].onsubmit({ preventDefault() {} });
  assert.equal(submissions, 1);
  assert.equal(ui["save-feedback"].textContent, "Save feedback");
  assert.equal(ui.feedback.value, "Please include tests");
  assert.match(ui["feedback-error"].textContent, /save your feedback again/);
  ui["revision-form"].onsubmit({ preventDefault() {} });
  await settled();
  assert.equal(submissions, 2);
  assert.equal(ui.notes.textContent, "Please include tests");
  assert.equal(ui["feedback-error"].hidden, true);
});

test("a poll can confirm feedback after a conflict when the first history check failed", async () => {
  const { ui, open, runs, snapshot, responses, poll } = await dashboard({
    onDecision({ feedback }) {
      Object.assign(runs[0], { version: "saved", state: "revision_requested", feedback });
      responses.delete("/api");
      return Response.json({ error: "Stale plan" }, { status: 409 });
    },
  });
  Object.assign(snapshot, { busy: true, active: "two", activity: "planning" });
  await open(0);
  await saveFeedback(ui, "Please include tests");
  assert.equal(ui.error.textContent, "Stale plan");
  responses.set("/api", snapshot);
  await poll();
  assert.equal(ui.notes.textContent, "Please include tests");
  assert.equal(ui.recovery.hidden, true);
  assert.equal(ui.error.hidden, true);
  assert.equal(ui["refresh-error"].hidden, true);
});

test("when switching plans offline, both drafts are accessible until the editor returns", async () => {
  const { ui, open, responses, snapshot } = await dashboard();
  await open(0);
  ui.change.onclick();
  type(ui.feedback, "First draft");
  await open(1);
  ui.change.onclick();
  type(ui.feedback, "Second draft");
  responses.delete("/api");
  ui.runs.children[0].onclick();
  await settled();
  assert.equal(ui.review.hidden, true);
  assert.deepEqual(recovered(ui).map(field => field.value), ["First draft", "Second draft"]);
  assert.ok(recovered(ui).every(field => field.readOnly));
  responses.set("/api", snapshot);
  await ui.refresh.onclick();
  assert.equal(ui.feedback.value, "First draft");
  assert.equal(ui.recovery.hidden, true);
  await open(1);
  assert.equal(ui.feedback.value, "Second draft");
});

test("copy instructions reflect the latest clipboard result", async () => {
  let blocked = false;
  const { ui, open, runs } = await dashboard({
    clipboard: { writeText() { if (blocked) throw new Error("Clipboard unavailable"); } },
  });
  await open(0);
  ui.change.onclick();
  type(ui.feedback, "Copy this draft");
  Object.assign(runs[0], { revision: 2, version: "new" });
  await ui.refresh.onclick();
  const copy = ui.recovery.querySelectorAll("button").find(button => button.textContent === "Copy notes");
  const [hint] = ui.recovery.querySelectorAll("p");
  const guidance = hint.textContent;
  await copy.onclick();
  assert.equal(copy.textContent, "Copied");
  blocked = true;
  await copy.onclick();
  assert.equal(copy.textContent, "Copy notes");
  assert.match(hint.textContent, /Text selected/);
  blocked = false;
  await copy.onclick();
  assert.equal(copy.textContent, "Copied");
  assert.equal(hint.textContent, guidance);
});
