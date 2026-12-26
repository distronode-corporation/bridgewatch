<!--
SPDX-FileCopyrightText: Distronode Corporation

SPDX-License-Identifier: Apache-2.0
-->

<script lang="ts">
  /**
   * The wizard window: the ui-wizard lane's `Wizard`, wired to the shell.
   *
   * The shell shows this window itself on a first launch with no config file,
   * and the tray and Settings re-open it. A re-run pre-fills from the current
   * configuration, and the wizard edits that file in place rather than
   * replacing it.
   *
   * The window is hidden by the SHELL, not from here: `wizard_save` hides it
   * once the file is written, and `wizard_skip` hides it and opens Settings on
   * the text tab. `onfinish` / `onskip` exist for the tests.
   */
  import { onMount } from "svelte";

  import { Wizard } from "./components/wizard";
  import type { WizardAnswers, WizardApi } from "./components/wizard/api";
  import { getConfigJson, inTauri, oauthApi, wizardApi, wizardInitial } from "./lib/ipc";
  import type { OAuthApi } from "./lib/oauth";

  interface Props {
    /** Injected by the tests; the shell's commands otherwise. */
    api?: WizardApi;
    /** Injected by the tests; the shell's sign-in commands otherwise (none outside Tauri). */
    oauth?: OAuthApi;
    onfinish?: () => void;
    onskip?: () => void;
  }

  let { api, oauth, onfinish, onskip }: Props = $props();

  const shellOAuth = $derived(oauth ?? (inTauri() ? oauthApi() : undefined));

  // `undefined` until the configuration has been read: the wizard seeds its
  // draft ONCE, so mounting it before the answers arrive would lose them.
  let initial = $state<Partial<WizardAnswers> | null | undefined>(undefined);

  // The account a re-run is editing is the fallback for `Connection.account`,
  // which an `{own: true}` token source needs to find its stored token.
  const shellApi = $derived(api ?? wizardApi(initial?.account));

  /** The answers on screen as text, so a file that says the same remounts nothing. */
  let seeded = "";
  /** Whether anything was clicked or typed since those answers were read. */
  let touched = false;
  let reads = 0;

  /**
   * Read the configuration and start the wizard from it, unless a run is
   * already in progress or already has these answers.
   */
  async function seed() {
    const seq = ++reads;
    let next: Partial<WizardAnswers> | null = null;
    if (inTauri()) {
      try {
        next = wizardInitial((await getConfigJson())?.config) ?? null;
      } catch {
        // A run on screen keeps the answers it has; a first one starts empty.
        if (initial !== undefined) return;
      }
    }
    if (seq !== reads) return;
    const text = JSON.stringify(next);
    if (initial !== undefined && (touched || text === seeded)) return;
    seeded = text;
    initial = next;
  }

  /**
   * The run is over: throw its wizard away and start the next one at step 1.
   *
   * ⛔ The shell HIDES this window, it never destroys it, so without this the
   * finished run stayed mounted: opening the wizard again showed its Review
   * step, and a token pasted into it stayed in the page (#199). The shell has
   * reloaded the file by the time a save answers, so this reads the new one.
   */
  function restart() {
    initial = undefined;
    touched = false;
    void seed();
  }

  const touch = () => (touched = true);

  onMount(() => void seed());
</script>

<!-- Focused again: a file edited since (Skip opens it in Settings) is what an
     untouched wizard pre-fills from. One in progress is left alone. -->
<svelte:window
  onfocus={() => {
    if (!touched) void seed();
  }}
  onclick={touch}
  oninput={touch}
/>

<main class="bg-background text-foreground h-full overflow-hidden p-4 text-[13px]">
  {#if initial !== undefined}
    {#key initial}
      <Wizard
        api={shellApi}
        oauth={shellOAuth}
        {initial}
        onFinish={() => {
          restart();
          onfinish?.();
        }}
        onSkip={() => {
          restart();
          onskip?.();
        }}
      />
    {/key}
  {/if}
</main>
