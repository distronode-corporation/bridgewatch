// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

import { flushSync, mount, unmount } from "svelte";
import { afterEach, describe, expect, it } from "vitest";

import fixture from "../lib/__fixtures__/ca41ab28.json" with { type: "json" };
import type { PipelineView, Snapshot, WatchView } from "../lib/types";
import { createExpansionStore } from "./jobs";
import WatchSection from "./WatchSection.svelte";

/**
 * One watch's block in the popover, mounted on its own.
 *
 * The popover test covers what this renders from a real snapshot; what is here
 * is the part that needs a CLICK (a secondary watch is one line until asked)
 * and the names the core reports as failures elsewhere in the pipeline, which
 * are links or they are dead text.
 */

const snapshot = fixture as unknown as Snapshot;
const ROW = snapshot.watches[0].rows[0];

let host: HTMLDivElement;
let component: Record<string, unknown> | null = null;

afterEach(() => {
  if (component) void unmount(component);
  component = null;
  host?.remove();
});

function render(watch: WatchView, extra: Record<string, unknown> = {}) {
  host = document.createElement("div");
  document.body.append(host);
  component = mount(WatchSection, {
    target: host,
    props: { watch, now: Date.parse("2026-09-17T15:00:00Z"), expansion: createExpansionStore(), ...extra },
  });
  flushSync();
  return {
    rows: () => host.querySelectorAll(".row"),
    disclose: () => {
      host.querySelector<HTMLButtonElement>("button.disclosure")!.click();
      flushSync();
    },
  };
}

function secondary(rows: PipelineView[]): WatchView {
  return { id: "hourly", role: "secondary", icon_state: null, rows, error: null };
}

describe("WatchSection, a secondary watch", () => {
  it("shows its newest row and nothing else until it is opened", () => {
    // ⚠ Not zero rows: a header with no information in it reads as a bug. The
    // point of the role is that an hourly schedule which is red by design does
    // not shout, not that it disappears.
    const h = render(secondary([ROW, { ...ROW, id: ROW.id - 1, sha7: "0000000" }]));
    expect(h.rows().length).toBe(1);
    expect(host.querySelector(".sha")?.textContent?.trim()).toBe("ca41ab2");
    const disclosure = host.querySelector("button.disclosure")!;
    expect(disclosure.getAttribute("aria-expanded")).toBe("false");
    h.disclose();
    expect(h.rows().length).toBe(2);
    // The name stays put; aria-expanded carries the state.
    expect(disclosure.getAttribute("aria-label")).toBe("Show all rows of hourly");
    expect(disclosure.getAttribute("aria-expanded")).toBe("true");
  });

  it("keeps the collapsed row's detail hidden", () => {
    const h = render(secondary([ROW]));
    expect(host.querySelectorAll("[data-bridge]").length).toBe(0);
    expect(host.querySelector('[data-slot="pipeline-jobs"]')).toBe(null);
    h.disclose();
    expect(host.querySelectorAll("[data-bridge]").length).toBe(ROW.bridges.length);
  });
});

describe("WatchSection, a primary watch with nothing in it", () => {
  it("says why it is empty and does not call itself secondary", () => {
    render({ id: "main-push", role: "primary", icon_state: null, rows: [], error: null });
    expect(host.querySelector(".role")).toBe(null);
    expect(host.textContent).toContain("no matching pipelines");
    expect(host.querySelector("button.disclosure")).toBe(null);
  });

  it("shows the error instead, when there is one", () => {
    render({
      id: "main-push",
      role: "primary",
      icon_state: null,
      rows: [],
      error: "401 Unauthorized (token for account gitlab.com)",
    });
    expect(host.querySelector(".error")?.textContent).toContain("401 Unauthorized");
    expect(host.textContent).not.toContain("no matching pipelines");
  });
});

describe("PipelineRow, the names of failures that are somewhere else", () => {
  it("links a post-deploy failure to the job inside the child pipeline", () => {
    // ⛔ `parent_jobs` alone misses both kinds: a sibling failure is usually a
    // BRIDGE, and a post-deploy failure happened inside a CHILD. Every such
    // name rendered as plain text on a row otherwise full of working links,
    // which is the one name on the row that explains the icon.
    const bridge = ROW.bridges.find((b) => b.jobs.length > 0)!;
    const job = bridge.jobs[0];
    render({
      id: "main-push",
      role: "primary",
      icon_state: "deployed_with_failure",
      rows: [{ ...ROW, sibling_failures: [], post_deploy_failures: [job.name] }],
      error: null,
    });
    const note = [...host.querySelectorAll(".notes .note")].find((n) =>
      n.textContent?.includes("after deploy"),
    );
    expect(note, "no post-deploy note on the row").toBeTruthy();
    expect(note!.querySelector("a")?.getAttribute("href")).toBe(job.web_url);
  });

  it("renders a name it cannot find as text rather than a dead link", () => {
    render({
      id: "main-push",
      role: "primary",
      icon_state: "deployed_with_failure",
      rows: [{ ...ROW, sibling_failures: ["a-job-in-a-pipeline-nobody-fetched"] }],
      error: null,
    });
    const note = [...host.querySelectorAll(".notes .note")].find((n) =>
      n.textContent?.includes("sibling"),
    );
    expect(note?.textContent).toContain("a-job-in-a-pipeline-nobody-fetched");
    expect(note?.querySelector("a[href]")).toBe(null);
  });
});

describe("WatchSection, the job view's mode", () => {
  const primary = (jobs?: "failures" | "all"): WatchView => ({
    id: "main-push",
    role: "primary",
    icon_state: "deployed_with_failure",
    rows: [ROW],
    error: null,
    ...(jobs ? { jobs } : {}),
  });

  it("follows the effective mode the core resolved for the watch", () => {
    render(primary("failures"));
    expect(host.querySelector('[data-slot="pipeline-jobs"]')?.getAttribute("data-mode")).toBe("failures");
    // Failures mode drops the passing parent jobs the "all" view lists.
    const passing = ROW.parent_jobs.find((j) => j.class === "passed");
    expect(passing, "the fixture has a passing parent job").toBeTruthy();
    expect(host.querySelector(`[data-job-id="${passing!.id}"]`)).toBe(null);
  });

  it("lists every job when the watch says all, and when an old recording says nothing", () => {
    const passing = ROW.parent_jobs.find((j) => j.class === "passed")!;
    render(primary("all"));
    expect(host.querySelector('[data-slot="pipeline-jobs"]')?.getAttribute("data-mode")).toBe("all");
    expect(host.querySelector(`[data-job-id="${passing.id}"]`)).toBeTruthy();
    void unmount(component!);
    component = null;
    host.remove();
    render(primary());
    expect(host.querySelector('[data-slot="pipeline-jobs"]')?.getAttribute("data-mode")).toBe("all");
  });
});

describe("PipelineRow, the deploy ETA", () => {
  const primary = (row: PipelineView): WatchView => ({
    id: "main-push",
    role: "primary",
    icon_state: "running",
    rows: [row],
    error: null,
  });

  it("shows the usual time and how far in the row is when the core sent an estimate", () => {
    // `now` in `render` is 15:00:00, so a row created 14:53:30 is 6m 30s in.
    render(
      primary({
        ...ROW,
        live: true,
        deploy: "in_progress",
        created_at: "2026-09-17T14:53:30Z",
        eta: { typical_secs: 660, elapsed_secs: 385 },
      }),
    );
    expect(host.querySelector(".row .eta")?.textContent?.trim()).toBe("usually ~11m \u00b7 6m 30s in");
  });

  it("shows nothing for a row the core sent no estimate for", () => {
    // The real recording is settled and predates the key: it must render no
    // ETA line at all, not an empty one.
    render(primary(ROW));
    expect(host.querySelector(".row")).not.toBe(null);
    expect(host.querySelector(".row .eta")).toBe(null);
  });
});

describe("PipelineRow, the commit title", () => {
  const primary = (row: PipelineView): WatchView => ({
    id: "main-push",
    role: "primary",
    icon_state: "deployed",
    rows: [row],
    error: null,
  });

  it("shows the title last on the commit's line, with the whole line as its tooltip", () => {
    render(primary({ ...ROW, title: "Ship the popover keys" }));
    const title = host.querySelector<HTMLElement>(".row .sub .title");
    expect(title?.textContent).toBe("Ship the popover keys");
    expect(title?.getAttribute("title")).toBe("Ship the popover keys");
    // Last on the line, where it takes the room that is left and truncates.
    const sub = [...host.querySelector(".row .sub")!.children];
    expect(sub[0].classList.contains("sha")).toBe(true);
    expect(sub.at(-1)).toBe(title);
  });

  it("shows nothing for a row with no title, the recorded snapshots included", () => {
    render(primary(ROW));
    expect(host.querySelector(".row .title")).toBe(null);
  });
});

describe("WatchSection, the layout", () => {
  function primary(rows: PipelineView[], icon_state: WatchView["icon_state"] = "deployed"): WatchView {
    return { id: "main-push", role: "primary", icon_state, rows, error: null };
  }

  it("is set apart by 16px of space, with no tinted band and no rule", () => {
    render(primary([ROW]));
    const section = host.querySelector<HTMLElement>("section.watch")!;
    expect(section.classList).toContain("pt-4");
    expect(section.className).not.toMatch(/border-b/);
    expect(section.querySelector("header")!.className).not.toMatch(/bg-muted/);
  });

  it("says a row's state when the watch header does not already say it", () => {
    // The second row failed under a deployed watch: its state is news.
    const failed = { ...ROW, id: ROW.id - 1, state: "failed" as const, deploy: "absent" };
    render(primary([{ ...ROW, state: "deployed" as const }, failed]));
    const [first, second] = [...host.querySelectorAll(".row")];
    expect(first.querySelector(".state")?.classList.contains("sr-only")).toBe(true);
    expect(second.querySelector(".state")?.classList.contains("sr-only")).toBe(false);
    expect(second.querySelector(".state")?.textContent?.trim()).toBe("failed");
  });

  it("shows the deploy pill when it adds something the state word does not", () => {
    render(primary([{ ...ROW, state: "running" as const, deploy: "in_progress" }], "running"));
    expect(host.querySelector(".row .deploy")?.textContent?.trim()).toBe("deploying");
  });

  it("truncates a long watch id instead of pushing the state off the line", () => {
    const long = "a-watch-whose-name-is-much-longer-than-the-popover-is-wide";
    render({ ...primary([ROW]), id: long });
    const id = host.querySelector<HTMLElement>("header .id")!;
    expect(id.classList).toContain("truncate");
    expect(id.getAttribute("title")).toBe(long);
    expect(host.querySelector("header [data-headline]")!.classList).toContain("shrink-0");
  });
});


describe("WatchSection, acknowledging a failure", () => {
  const failed: WatchView = { id: "web", role: "primary", icon_state: "failed", rows: [ROW], error: null };
  const button = () => host.querySelector<HTMLButtonElement>("[data-slot=acknowledge]");

  it("offers it on a failed primary watch and says which way it was clicked", () => {
    const calls: [string, boolean][] = [];
    render(failed, { onacknowledge: (w: string, a: boolean) => calls.push([w, a]) });
    expect(button()?.textContent).toBe("acknowledge");
    // A plain action, not a toggle: the label says what a click does.
    expect(button()?.hasAttribute("aria-pressed")).toBe(false);
    expect(button()?.getAttribute("aria-label")).toBe("Acknowledge the failure of web");
    expect(host.querySelector("[data-slot=acknowledged]")).toBeNull();
    button()!.click();
    expect(calls).toEqual([["web", true]]);
  });

  it("shows an acknowledged failure, and undo takes it back", () => {
    const calls: [string, boolean][] = [];
    render(failed, { acknowledged: true, onacknowledge: (w: string, a: boolean) => calls.push([w, a]) });
    expect(host.querySelector("[data-slot=acknowledged]")?.textContent).toBe("acknowledged");
    expect(button()?.textContent).toBe("undo");
    expect(button()?.hasAttribute("aria-pressed")).toBe(false);
    expect(button()?.getAttribute("aria-label")).toBe("Undo acknowledging the failure of web");
    button()!.click();
    expect(calls).toEqual([["web", false]]);
  });

  it("offers it on deployed_with_failure, and on nothing that is not a failure", () => {
    const onacknowledge = () => {};
    render({ ...failed, icon_state: "deployed_with_failure" }, { onacknowledge });
    expect(button()).not.toBeNull();
    for (const icon_state of ["deployed", "running", "succeeded_no_deploy", "unknown"] as const) {
      void unmount(component!);
      host.remove();
      render({ ...failed, icon_state }, { onacknowledge });
      expect(button(), icon_state).toBeNull();
    }
  });

  it("never offers it on a secondary watch, or without a handler", () => {
    render({ ...failed, role: "secondary", icon_state: null }, { onacknowledge: () => {} });
    expect(button()).toBeNull();
    void unmount(component!);
    host.remove();
    render(failed);
    expect(button()).toBeNull();
  });
});

describe("WatchSection, a watch with a name", () => {
  it("shows the name, keeps the id in the tooltip, and is still keyed by the id", () => {
    const acknowledged: unknown[] = [];
    render(
      { id: "main-push", name: "Website", role: "primary", icon_state: "failed", rows: [ROW], error: null },
      { onacknowledge: (id: string, on: boolean) => acknowledged.push([id, on]) },
    );
    const title = host.querySelector<HTMLElement>("header .id")!;
    expect([title.textContent, title.title]).toEqual(["Website", "Website (main-push)"]);
    expect(host.querySelector("section")!.dataset.watch).toBe("main-push");
    const button = host.querySelector<HTMLButtonElement>('[data-slot="acknowledge"]')!;
    expect(button.getAttribute("aria-label")).toBe("Acknowledge the failure of Website");
    button.click();
    expect(acknowledged).toEqual([["main-push", true]]);
  });

  it("shows the id when there is no name", () => {
    render(secondary([ROW]));
    const title = host.querySelector<HTMLElement>("header .id")!;
    expect([title.textContent, title.title]).toEqual(["hourly", "hourly"]);
    expect(host.querySelector(".disclosure")!.getAttribute("aria-label")).toBe("Show all rows of hourly");
  });
});
