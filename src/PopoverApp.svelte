<!--
SPDX-FileCopyrightText: Distronode Corporation

SPDX-License-Identifier: Apache-2.0
-->

<script lang="ts">
  import { onMount } from "svelte";
  import Popover from "./components/Popover.svelte";
  import {
    acknowledgeFailure,
    applyConfigEdits,
    getSnapshot,
    getStatus,
    hidePopover,
    inTauri,
    onSnapshot,
    openExternal,
    openSettings,
    openWizard,
    pipelinesUrl,
    popoverOpened,
    quit,
    refreshNow,
    resizePopover,
    resumeNotifications,
  } from "./lib/ipc";
  import { crashReportsAnswer, shouldAskAboutCrashReports } from "./lib/crash-reports";
  import { messageOf } from "./lib/format";
  import { navigableRows, popoverKey } from "./lib/keyboard";
  import { createSingleFlight } from "./lib/single-flight";
  import type { Snapshot, Status } from "./lib/types";

  // An empty snapshot rather than a null one: the popover renders the same way
  // before the first tick as it does when every watch matched nothing, and a
  // separate loading state would be a second layout to keep correct.
  let snapshot = $state<Snapshot>({
    icon_state: "unknown",
    watches: [],
    errors: [],
    last_poll: new Date().toISOString(),
    request_log: [],
  });
  let status = $state<Status | null>(null);
  let now = $state(Date.now());
  /** Why the last thing asked of the shell did not happen; cleared when the popover hides. */
  let notice = $state("");
  /**
   * Set the moment an answer to the crash-report question is clicked, so the
   * question goes at once rather than at the next status, and cleared again if
   * the answer could not be saved.
   *
   * ⛔ Checked and set before the first `await`: two clicks landing before the
   * re-render would otherwise write twice, and the second could contradict
   * the first.
   */
  let crashAnswering = $state(false);
  const askCrashReports = $derived(shouldAskAboutCrashReports(status) && !crashAnswering);

  async function answerCrashReports(send: boolean) {
    if (crashAnswering) return;
    crashAnswering = true;
    notice = "";
    let saved = false;
    try {
      const result = await applyConfigEdits(crashReportsAnswer(send));
      saved = result.ok;
      if (!saved) {
        const why = result.diagnostics.map((d) => d.message).join("; ") || "the file was not written";
        notice = `Could not save the crash-report choice: ${why}`;
      }
    } catch (error) {
      notice = `Could not save the crash-report choice: ${messageOf(error)}`;
    }
    try {
      status = await getStatus();
    } catch {
      // The next second's status will say.
    }
    // Kept set on success: the status above already says it is answered, and
    // a stale one in flight must not put the question back for a second.
    if (!saved) crashAnswering = false;
  }

  onMount(() => {
    if (!inTauri()) return;

    let stop = false;
    const unlisten = onSnapshot((s) => (snapshot = s));

    void getSnapshot().then((s) => (snapshot = s));
    const refreshStatus = () => void getStatus().then((s) => (status = s));
    refreshStatus();

    /**
     * Whether anybody can see this window.
     *
     * ⛔ The shell hides the popover the moment it loses focus
     * (`WindowEvent::Focused(false)`), so for the overwhelming majority of the
     * time this window exists it is invisible — and the timer below went on
     * calling `get_status` once a second anyway, for the life of the process,
     * to update a clock nobody was reading.
     *
     * ⚠ Tracked as a flag rather than read from `document.hasFocus()` at each
     * tick: the two signals disagree across platforms, and a flag seeded true
     * fails in the harmless direction — a popover that keeps ticking — rather
     * than one that has gone quiet while on screen.
     */
    let visible = document.visibilityState !== "hidden";

    // One clock for every relative age on screen, ticked once a second. Each
    // component reading Date.now() itself would make a frame disagree with
    // itself by up to a second, which shows up as two rows the same age
    // rendering differently.
    const timer = setInterval(() => {
      if (stop || !visible) return;
      now = Date.now();
      refreshStatus();
      // Catches anything the click handler and the snapshot effect miss: a
      // relative age growing a character, a font finishing loading.
      measureAndResize();
    }, 1000);

    /** Everything a tick does, at the moment the window comes back. */
    function wake() {
      visible = true;
      now = Date.now();
      refreshStatus();
      measureAndResize();
    }

    // The window is shown by the Rust side, which also asks for the poll; this
    // covers the case where it is already visible and regains focus.
    const onFocus = () => {
      wake();
      void popoverOpened();
    };
    const onBlur = () => {
      visible = false;
      notice = "";
    };
    const onVisibility = () => {
      if (document.visibilityState === "hidden") visible = false;
      else wake();
    };
    window.addEventListener("focus", onFocus);
    window.addEventListener("blur", onBlur);
    document.addEventListener("visibilitychange", onVisibility);

    // Escape hides; the rest move between rows and refresh (lib/keyboard.ts).
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        void hidePopover();
        return;
      }
      const action = popoverKey(event, navigableRows(document), document.activeElement);
      if (!action) return;
      event.preventDefault();
      if (action.kind === "refresh") void refreshNow();
      else action.target.focus();
    };
    window.addEventListener("keydown", onKey);

    // A resize on the next frame, so a click that opened a disclosure is
    // measured after the DOM has been laid out again rather than before.
    const scheduleResize = () => requestAnimationFrame(measureAndResize);
    document.addEventListener("click", scheduleResize);
    measureAndResize();

    return () => {
      stop = true;
      clearInterval(timer);
      document.removeEventListener("click", scheduleResize);
      document.removeEventListener("visibilitychange", onVisibility);
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("blur", onBlur);
      window.removeEventListener("keydown", onKey);
      void unlisten.then((f) => f());
    };
  });

  /**
   * Ask the shell for the window this content needs.
   *
   * ⛔ `document.documentElement.scrollHeight` is the obvious measurement and
   * it is WRONG here: the popover fills the window, so that number is always
   * exactly the current window height and the window can never shrink or grow.
   * The natural height is the chrome plus the list's CONTENT, which is what
   * this reconstructs.
   *
   * ⛔ Not the list's `scrollHeight` either: the list is `flex-1`, so its box
   * is whatever the current window leaves it, and `scrollHeight` is never less
   * than that box. It grew the window and could never bring it back down once
   * a watch collapsed. The rows' own extent is not clamped by the window. The
   * shell caps the height at `ui.popover.max_height`.
   */
  let lastHeight = 0;

  /** The height of what is in the list, its own padding included, whatever its box. */
  function contentHeight(list: HTMLElement): number {
    let top = Infinity;
    let bottom = -Infinity;
    let first: Element | null = null;
    let last: Element | null = null;
    for (const child of list.children) {
      const r = child.getBoundingClientRect();
      // Nothing drawn (`display: none`) reports a zero rect at the origin.
      if (r.height <= 0) continue;
      if (r.top < top) [top, first] = [r.top, child];
      // The rows are stacked in a column, so each drawn one ends below the one before.
      [bottom, last] = [r.bottom, child];
    }
    const style = getComputedStyle(list);
    const px = (value: string) => parseFloat(value) || 0;
    const padding = px(style.paddingTop) + px(style.paddingBottom);
    if (!first || !last) return padding;
    // The list scrolls, so its children's margins do not collapse through it.
    const margins = px(getComputedStyle(first).marginTop) + px(getComputedStyle(last).marginBottom);
    return bottom - top + margins + padding;
  }

  function measureAndResize() {
    const root = document.querySelector<HTMLElement>("[data-popover]");
    const list = document.querySelector<HTMLElement>("[data-scroll]");
    if (!root || !list) return;
    // Everything that is not the list's box: the header, notices, the debug
    // pane, the footer and the border. Resizing the window changes the box,
    // not this, so a resize cannot feed back into the next measurement.
    // ⛔ A window shorter than that (a webview has no size before its first
    // show) leaves the root's box smaller than what is in it, so what it holds
    // counts then, or the first show opened short and grew (#119).
    const border = root.offsetHeight - root.clientHeight;
    const frame = Math.max(root.getBoundingClientRect().height, root.scrollHeight + border);
    const chrome = frame - list.clientHeight;
    const natural = Math.ceil(chrome + contentHeight(list));
    // A pixel of hysteresis: sub-pixel layout would otherwise send a command
    // every animation frame forever.
    if (natural > 0 && Math.abs(natural - lastHeight) > 1) {
      lastHeight = natural;
      void resizePopover(natural);
    }
  }

  /**
   * Re-measure whenever something that changes the content's height does.
   *
   * ⛔ At once, not on the next animation frame. Most of these changes arrive
   * while the window is hidden, and a webview runs no frame then: the
   * measurement came after the next show, so the popover was mapped at its
   * last height and grew or shrank on screen, placed for the height it no
   * longer had (#119). An effect runs after the DOM has its new content, and
   * reading a rect lays it out, hidden or not.
   */
  $effect(() => {
    void [snapshot, status, notice];
    if (inTauri()) measureAndResize();
  });

  /**
   * End a notification pause, then re-read the status so the strip goes at
   * once. ⛔ One request at a time: two clicks before the re-render would
   * otherwise send two.
   */
  let resuming = false;
  async function resume() {
    if (resuming) return;
    resuming = true;
    notice = "";
    try {
      await resumeNotifications();
      status = await getStatus();
    } catch (error) {
      notice = `Could not resume notifications: ${messageOf(error)}`;
    } finally {
      resuming = false;
    }
  }

  /**
   * Acknowledge a watch's failure, or take that back. The shell republishes the
   * snapshot, which is what moves the label; this only says when nothing
   * happened. ⛔ One request per watch at a time.
   */
  const acknowledging = createSingleFlight();
  function acknowledge(watch: string, acknowledged: boolean) {
    notice = "";
    acknowledging
      .run(watch, () => acknowledgeFailure(watch, acknowledged))
      ?.then((changed) => {
        if (!changed && acknowledged) notice = `Nothing to acknowledge on ${watch}: its failure has changed.`;
      })
      .catch((error) => (notice = `Could not acknowledge the failure: ${messageOf(error)}`));
  }

  /**
   * Ask the shell to open something; say why when it could not.
   *
   * ⛔ These were `void` calls, so a rejection (no handler for the URL, a
   * window that could not be created) left a button that did nothing at all.
   */
  function openOrSay(what: string, request: () => Promise<void>) {
    notice = "";
    request().catch((error) => (notice = `Could not open ${what}: ${messageOf(error)}`));
  }

  async function openPipelines() {
    const url = await pipelinesUrl();
    // The shell answers nothing rather than a URL that would 404: a project
    // addressed by numeric id has no page it can name before a pipeline shows.
    if (!url) {
      notice = "No pipelines page to open yet.";
      return;
    }
    await openExternal(url);
  }
</script>

<Popover
  {snapshot}
  {status}
  {now}
  {notice}
  onrefresh={() => void refreshNow()}
  onsettings={() => void openSettings()}
  onpipelines={() => openOrSay("the pipelines page", openPipelines)}
  onquit={() => void quit()}
  onfix={() => void openSettings("text")}
  onsetup={() => openOrSay("the setup wizard", openWizard)}
  {askCrashReports}
  oncrashreports={(send) => void answerCrashReports(send)}
  onresume={() => void resume()}
  onacknowledge={acknowledge}
/>
