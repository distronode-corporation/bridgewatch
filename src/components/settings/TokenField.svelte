<!--
SPDX-FileCopyrightText: Distronode Corporation

SPDX-License-Identifier: Apache-2.0
-->

<script lang="ts" module>
  import { createSingleFlight } from "../../lib/single-flight";

  /**
   * The credential-store writes (save, forget, sign out), one per account at
   * a time. Module-wide, as the job tools' guard is, so a form re-rendered by
   * a reload mid-write is still guarded.
   */
  const TOKEN_WRITES = createSingleFlight();
</script>

<script lang="ts">
  import { untrack } from "svelte";

  import { Button } from "$lib/components/ui/button/index.js";
  import DeviceSignIn from "../DeviceSignIn.svelte";
  import { setOwnToken, clearOwnToken, inTauri, oauthApi, ownTokenStatus } from "../../lib/ipc";
  import { messageOf } from "../../lib/format";
  import { mismatchText, type OAuthApi, type OAuthAvailability, type SignInStatus } from "../../lib/oauth";
  import { ownTokenText, type OwnTokenStatus } from "../../lib/own-token";
  import { cliName, defaultBaseUrl, providerName } from "../../lib/providers";
  import type { Edit, Provider } from "../../lib/types";
  import { concretePath, entry as registryEntry } from "../../lib/settings/registry";
  import { cliKeyringService, formatCommand, parseCommand } from "../wizard/model";
  import { CHECK, FIELD_LABEL, HINT, INPUT, ROW, ROW_TEXT } from "./styles";

  interface Props {
    account: string;
    /** The `token` value as the core serialised it. */
    value: unknown;
    onedit: (edits: Edit[]) => void | Promise<void>;
    /** The account's provider: which CLI's keyring item the preset names. */
    provider?: Provider;
    /** The account's `base_url`, which the preset's service is derived from. */
    baseUrl?: string;
    /** Sign-in commands: the shell's in the app, a fake in a test, none elsewhere. */
    oauth?: OAuthApi;
    /** What the own entry holds: the shell's in the app, a fake in a test, none elsewhere. */
    ownStatus?: (account: string) => Promise<OwnTokenStatus>;
    /**
     * Whether a watch polls this account. ⛔ Only then is its stored
     * credential read to show a status: Settings mounts hidden at launch, and
     * reading every account's entry is a credential store visit per account
     * that nothing is waiting on.
     */
    watched?: boolean;
  }

  let {
    account,
    value,
    onedit,
    provider = "gitlab",
    baseUrl = "",
    oauth = inTauri() ? oauthApi() : undefined,
    ownStatus = inTauri() ? ownTokenStatus : undefined,
    watched = true,
  }: Props = $props();

  /** The instance the account talks to: its `base_url`, or the provider's default when the file has none. */
  const instance = $derived(baseUrl.trim() || defaultBaseUrl(provider));

  const github = $derived(provider === "github");
  /** glab for a GitLab account, gh for a GitHub one: never offered across. */
  const cli = $derived(cliName(provider));
  const preset = $derived(cliKeyringService(provider, baseUrl));
  const kinds = $derived<[Kind, string][]>([
    ["keyring", `${cli} / OS keyring`],
    ["env", "Environment variable"],
    ["command", "Command"],
    ["own", "bridgewatch's own entry"],
  ]);

  /**
   * Fill the keyring pair with the CLI's item, which the button (drawn only when
   * there is one) passes. Nothing is written until "Use this source".
   */
  function usePreset(item: string) {
    service = item;
    user = "";
  }

  const meta = registryEntry("accounts.*.token");
  // ⛔ `accounts.${account}.token` was a template string, and an account called
  // `gitlab.com` (the obvious name, since an account is usually named after
  // its host) has a dot in it. The core's `split_path` then walked INTO the
  // name and wrote `[accounts.gitlab.com.token]`, a nested table nobody asked
  // for, so the token source of that account could not be changed from this
  // window at all.
  const path = $derived(concretePath("accounts.*.token", account));

  type Kind = "oauth" | "keyring" | "env" | "command" | "own";

  const current = $derived.by<{
    kind: Kind;
    service: string;
    user: string;
    env: string;
    command: string;
    clientId: string;
  }>(
    () => {
      const v = (value ?? {}) as Record<string, unknown>;
      if ("oauth" in v) {
        const o = v.oauth as { client_id?: string } | boolean;
        const clientId = typeof o === "object" && o !== null ? (o.client_id ?? "") : "";
        return { kind: "oauth", service: "", user: "", env: "", command: "", clientId };
      }
      if ("keyring" in v) {
        const k = v.keyring as { service?: string; user?: string };
        return { kind: "keyring", service: k.service ?? "", user: k.user ?? "", env: "", command: "", clientId: "" };
      }
      if ("env" in v) {
        return { kind: "env", service: "", user: "", env: String(v.env ?? ""), command: "", clientId: "" };
      }
      if ("command" in v) {
        // ⛔ Shown and written back with the wizard's quote-aware pair. A plain
        // join/split broke `sh -c 'pass show gitlab/pat'` into five words the
        // first time anybody pressed "Use this source" on it.
        const argv = Array.isArray(v.command) ? (v.command as string[]) : [];
        return { kind: "command", service: "", user: "", env: "", command: formatCommand(argv), clientId: "" };
      }
      return { kind: "own", service: "", user: "", env: "", command: "", clientId: "" };
    },
  );

  let kind = $state<Kind>("own");
  let service = $state("");
  let user = $state("");
  let envVar = $state("");
  let command = $state("");
  let pasted = $state("");
  let message = $state("");
  let clientId = $state("");
  let availability = $state<OAuthAvailability | null>(null);
  let status = $state<SignInStatus | null>(null);
  /** Why the stored sign-in could not be read, when it could not. */
  let statusError = $state("");

  /** What the own entry holds, when the own option is shown. */
  let stored = $state<OwnTokenStatus | null>(null);
  let storedError = $state("");
  let storedSeq = 0;

  /**
   * ⛔ Read again whenever the account's address changes, because that is what
   * turns "Stored for X" into "Stored for X; paste one for Y". The shell compares
   * against the FILE's base_url, so this re-reads after the file did.
   *
   * ⛔ And when the window is focused. Settings is mounted, hidden, for the
   * life of the app, while the poller binds a 1.x entry and other programs
   * write the store: the answer read at launch said "Stored for X" of an entry
   * that was tied to nothing (#199). The read is quiet, so it raises no prompt.
   *
   * ⛔ And ONLY then. The effect below depends on one string, not on `current`:
   * `current` is a new object on every re-read of the file, so an effect
   * reading `current.kind` ran again after every save of any field, and every
   * run was a credential store read (on macOS, before reads were quiet, a
   * Keychain dialog each time).
   */
  async function loadStored() {
    const api = ownStatus;
    if (!api) return;
    const seq = ++storedSeq;
    try {
      const answer = await api(account);
      if (seq !== storedSeq) return;
      stored = answer;
      storedError = "";
    } catch (error) {
      if (seq !== storedSeq) return;
      stored = null;
      storedError = `Could not read the stored token: ${messageOf(error)}`;
    }
  }
  const storedKey = $derived(kind === "own" && current.kind === "own" && watched ? `${account}\n${baseUrl}` : "");
  $effect(() => {
    if (storedKey) void untrack(() => loadStored());
  });
  const storedLine = $derived(stored ? ownTokenText(stored, instance) : null);

  /** Ask the shell whether sign-in can work here, whenever the instance or the typed client id changes. */
  let availabilitySeq = 0;
  $effect(() => {
    const api = oauth;
    const seq = ++availabilitySeq;
    const args = [provider, instance, clientId.trim() || null] as const;
    if (!api) return;
    void api
      .availability(...args)
      .then((a) => {
        if (seq === availabilitySeq) availability = a;
      })
      .catch(() => {});
  });

  /**
   * "Sign in" is listed first when it can work (a built-in or typed client id)
   * or when the file already says so; otherwise the four others are all there is,
   * exactly as before.
   */
  const offerSignIn = $derived(
    !!oauth && (current.kind === "oauth" || kind === "oauth" || availability?.available === true),
  );
  const choices = $derived<[Kind, string][]>(
    offerSignIn ? [["oauth", `Sign in with ${providerName(provider)}`], ...kinds] : kinds,
  );

  /** The file already signs in through exactly the application the form names. */
  const fileHasThisSignIn = $derived(current.kind === "oauth" && current.clientId === clientId.trim());

  /**
   * The client id the sign-in in progress started with. ⛔ What is written on
   * success is THIS, not whatever the box says by then: an edit while the code
   * was pending would otherwise name an application that never issued the tokens.
   */
  let signingClientId = "";

  /** Who this account is signed in as, when it signs in. */
  async function loadStatus() {
    if (!oauth) return;
    try {
      status = await oauth.status(account);
      statusError = "";
    } catch (error) {
      // ⛔ Not "Not signed in.": a locked keychain or a denied prompt is not
      // the absence of a sign-in, and saying so sent people to sign in again.
      status = null;
      statusError = `Could not read the sign-in: ${messageOf(error)}`;
    }
  }
  /** One string, for the reason `storedKey` is one. */
  const signInKey = $derived(current.kind === "oauth" && watched ? account : "");
  $effect(() => {
    if (signInKey) void untrack(() => loadStatus());
  });

  /**
   * Seed the controls from the file, and then LEAVE THEM ALONE.
   *
   * ⛔ This used to assign on every run, and it runs whenever the document is
   * re-read — which is after every save of any other field, on any tab, plus
   * every reload. So typing a service name here and then changing a poll
   * interval two tabs away silently wiped what had been typed, with nothing on
   * screen to say it had happened. Re-seeding only when the FILE's token
   * actually changed keeps another window's edit flowing in while leaving an
   * unapplied one in place.
   *
   * ⚠ `untrack`, or reading `seeded` here would make this effect its own
   * dependency and it would never settle.
   */
  let seeded = $state("");

  $effect(() => {
    const fromFile = JSON.stringify(current);
    if (fromFile === untrack(() => seeded)) return;
    seeded = fromFile;
    kind = current.kind;
    service = current.service;
    user = current.user;
    envVar = current.env;
    command = current.command;
    clientId = current.clientId;
  });

  /** The five variant keys of the `token` enum, of which exactly one may exist. */
  const VARIANTS = ["keyring", "env", "command", "own", "oauth"] as const;

  /**
   * Write one variant of the token enum.
   *
   * ⛔ The OTHER THREE are unset, not the whole table. The four forms are
   * mutually exclusive variants of one enum, so leaving two keys present makes
   * the file refuse to load with an unhelpful serde message — but removing
   * `token` outright and writing it again moved it to the END of its account
   * table, under `timeout_secs` and the backoff block, every single time
   * anybody touched the source. `toml_edit` appends a key it has never seen;
   * a key it can find keeps its place.
   */
  function write(variant: (typeof VARIANTS)[number], edits: Edit[]) {
    const stale: Edit[] = VARIANTS.filter((v) => v !== variant).map((v) => ({
      op: "unset",
      path: `${path}.${v}`,
    }));
    onedit([...stale, ...edits]);
  }

  function chooseKeyring() {
    write("keyring", [
      { op: "set", path: `${path}.keyring.service`, value: { string: service } },
      { op: "set", path: `${path}.keyring.user`, value: { string: user } },
    ]);
  }

  function chooseEnv() {
    write("env", [{ op: "set", path: `${path}.env`, value: { string: envVar } }]);
  }

  function chooseCommand() {
    // ⛔ No question here. The SHELL asks (Lo13): it answers a write that
    // introduces or changes a `command` source with a confirmation request,
    // worded by Rust and tied to the exact text, and writes nothing until the
    // settings window sends it back. The question this component used to ask
    // was advisory: "Edit as text" and a raw `apply_config_edits` walked past it.
    const argv = parseCommand(command);
    if (argv.length === 0 || !argv[0].trim()) {
      message = "A command source needs a program to run.";
      return;
    }
    write("command", [
      {
        op: "set",
        path: `${path}.command`,
        value: { array: argv.map((a) => ({ string: a })) },
      },
    ]);
  }

  function chooseOwn() {
    write("own", [{ op: "set", path: `${path}.own`, value: { boolean: true } }]);
  }

  function chooseOauth(id = clientId.trim()) {
    // `oauth` is written as `true` or as `{ client_id = ".." }`, and the core
    // cannot set a key inside a boolean, so the key is cleared first either way.
    write("oauth", [
      { op: "unset", path: `${path}.oauth` },
      id
        ? { op: "set", path: `${path}.oauth.client_id`, value: { string: id } }
        : { op: "set", path: `${path}.oauth`, value: { boolean: true } },
    ]);
  }

  /**
   * Run one credential-store write unless this account already has one on its
   * way. ⛔ Save, Forget and Sign out share the key, so a double click sends
   * one write and a Forget cannot race a Save still in flight.
   */
  function storeWrite(task: () => Promise<void>) {
    void TOKEN_WRITES.run(`token:${account}`, task);
  }

  // Drawn only while signed in, which needs the sign-in commands; the button passes them.
  function signOut(api: OAuthApi) {
    storeWrite(async () => {
      message = "";
      try {
        await api.signOut(account);
        status = null;
        statusError = "";
        message = "Signed out. The sign-in is removed from the credential store.";
      } catch (error) {
        message = messageOf(error);
      }
    });
  }

  function apply() {
    message = "";
    switch (kind) {
      case "keyring":
        chooseKeyring();
        break;
      case "env":
        chooseEnv();
        break;
      case "command":
        chooseCommand();
        break;
      case "own":
        chooseOwn();
        break;
      case "oauth":
        chooseOauth();
        break;
    }
  }

  function saveToken() {
    storeWrite(async () => {
      message = "";
      try {
        await setOwnToken(account, pasted);
        // ⛔ Cleared immediately. The token has gone to the OS credential store
        // and must not sit in a DOM node for the life of the window.
        pasted = "";
        message = "Saved to the credential store.";
        void loadStored();
      } catch (error) {
        message = messageOf(error);
      }
    });
  }

  function forgetToken() {
    storeWrite(async () => {
      message = "";
      try {
        await clearOwnToken(account);
        message = "Removed from the credential store. This account stops polling until a token is set again.";
        void loadStored();
      } catch (error) {
        message = messageOf(error);
      }
    });
  }
</script>

<svelte:window
  onfocus={() => {
    if (storedKey) void loadStored();
  }}
/>

<!-- The Sign-in card's first row: the methods, then an inset panel holding the
     chosen one's details (its status line included), then ONE row of actions. -->
<div class={["token", ROW]}>
  <div class={ROW_TEXT}>
    <div class={["label", FIELD_LABEL]}>{meta.label}</div>
    <p class={["hint m-0", HINT]}>{meta.hint}</p>
  </div>
  <div class="body flex basis-full flex-col gap-3">
    <div
      class="choices flex flex-wrap gap-x-4 gap-y-2"
      role="radiogroup"
      aria-label={meta.label}
    >
      {#each choices as [id, label] (id)}
        <label class="choice text-ui-body flex cursor-pointer items-center gap-1.5">
          <input
            type="radio"
            class={CHECK}
            name={`token-${account}`}
            value={id}
            checked={kind === id}
            onchange={() => (kind = id as Kind)}
          />
          {label}
        </label>
      {/each}
    </div>

    <div class="panel bg-muted/40 flex flex-col gap-2 rounded-lg p-3" data-slot="token-panel" data-kind={kind}>
      {#if kind === "oauth" && oauth}
        <input
          type="text"
          class={INPUT}
          placeholder={availability?.builtin ? "client id (empty: bridgewatch's own application)" : "client id of your OAuth application"}
          aria-label="OAuth client id"
          spellcheck={false}
          autocomplete="off"
          bind:value={clientId}
        />
        <p class={["hint m-0", HINT]}>
          {#if provider === "github"}
            A GitHub App with "Enable Device Flow" ticked; GitHub Enterprise Server needs one of its own.
          {:else}
            An application that is not confidential, with the read_api scope; a self-managed GitLab needs one of its own.
          {/if}
          The sign-in is kept in the OS credential store and renews itself.
        </p>
        {#if status?.mismatch}
          <!-- The poller never sends a sign-in that does not fit the account, so it is not shown as signed in. -->
          <p class="text-tone-red text-ui-body m-0" data-slot="oauth-status" role="alert">
            {mismatchText(status.mismatch)}
          </p>
        {:else if status}
          <p class="signed-in text-ui-body m-0" data-slot="oauth-status">
            Signed in as <code>@{status.login ?? "unknown"}</code>
          </p>
        {:else if statusError}
          <p class="text-tone-red text-ui-body m-0" data-slot="oauth-status" role="alert">{statusError}</p>
        {:else if current.kind === "oauth" && !watched}
          <p class={["hint m-0", HINT]} data-slot="oauth-status">No watch polls this account, so its sign-in is not read here.</p>
        {:else if current.kind === "oauth"}
          <p class={["hint m-0", HINT]} data-slot="oauth-status">Not signed in.</p>
        {/if}
        {#if provider === "github" && availability?.install_url}
          <p class={["hint m-0", HINT]} data-slot="install-app">
            The app sees only repositories on accounts it is installed on.
            <button type="button" class="underline" onclick={() => void oauth?.openInstall(provider, instance)}
              >Install it on an organisation</button
            >
          </p>
        {/if}
      {:else if kind === "keyring"}
        <div class="pair flex gap-2">
          <input type="text" class={INPUT} placeholder="service" aria-label="Keyring service" bind:value={service} />
          <input type="text" class={INPUT} placeholder="user (may be empty)" aria-label="Keyring user" bind:value={user} />
        </div>
        {#if github}
          <p class={["hint m-0", HINT]}>
            <code>gh</code> keeps two items per host; the one with an empty user is its active account,
            which follows <code>gh auth switch</code>. The command <code>gh auth token</code> is the
            portable alternative.
          </p>
        {:else}
          <p class={["hint m-0", HINT]}>
            An empty user is legal and is what <code>glab</code> writes. The core shells out to
            <code>security</code> / <code>secret-tool</code> for that case, because the keyring crate
            refuses it before reaching the store.
          </p>
        {/if}
      {:else if kind === "env"}
        <input
          type="text"
          class={INPUT}
          aria-label="Environment variable"
          placeholder={github ? "BRIDGEWATCH_TOKEN_GITHUB" : "BRIDGEWATCH_TOKEN_GITLAB"}
          bind:value={envVar}
        />
      {:else if kind === "command"}
        <input
          type="text"
          class={INPUT}
          aria-label="Command"
          placeholder={github ? "gh auth token" : "pass gitlab/pat"}
          bind:value={command}
        />
        <p class={["hint m-0", HINT]}>
          Runs on every token refresh. A program that prints anything besides the token is refused at
          resolve time, with advice.
        </p>
      {:else}
        <p class={["hint m-0", HINT]}>
          Read from <code>bridgewatch:{account}</code> in the OS credential store. Paste a token below
          to write it; it is never put in the configuration file. It is sent only to the server it was
          saved for.
        </p>
        {#if storedLine?.alert}
          <!-- The core never sends a token saved for another server, so this is not shown as stored. -->
          <p class="text-tone-red text-ui-body m-0" data-slot="own-status" role="alert">{storedLine.text}</p>
        {:else if storedLine}
          <p class={["hint m-0", HINT]} data-slot="own-status">{storedLine.text}</p>
        {:else if storedError}
          <p class="text-tone-red text-ui-body m-0" data-slot="own-status" role="alert">{storedError}</p>
        {:else if current.kind === "own" && !watched}
          <p class={["hint m-0", HINT]} data-slot="own-status">No watch polls this account, so its stored token is not read here.</p>
        {/if}
        <input
          type="password"
          class={INPUT}
          aria-label="Token to save"
          placeholder={github ? "ghp_… or github_pat_…" : "glpat-…"}
          bind:value={pasted}
          autocomplete="off"
        />
      {/if}
    </div>

    <!-- One row of actions for the chosen method. -->
    <div class="actions flex flex-wrap items-start gap-2" data-slot="token-actions">
      {#if kind === "oauth" && oauth}
        <DeviceSignIn
          api={oauth}
          request={() => {
            signingClientId = clientId.trim();
            return { account, provider, base_url: instance, client_id: signingClientId || null };
          }}
          label={status ? "Sign in again" : undefined}
          variant={status ? "outline" : "default"}
          onsignedin={() => {
            // Signing in stores the tokens, and pressing Sign in on this option
            // is the choice itself, so the account is switched to it in the same
            // step. It used to wait for "Use this source", and a real sign-in
            // on 2026-09-19 left both accounts reading their old source with a
            // stored sign-in nobody used.
            // ⛔ A different client id counts as switching too: signing in with a
            // typed id while the file still says the built-in one stored tokens
            // the file's application could never refresh.
            const switching = !(current.kind === "oauth" && current.clientId === signingClientId);
            if (switching) chooseOauth(signingClientId);
            // Who signed in is the status line's to say, once; this line only
            // adds that the source changed.
            message = switching ? "This account now uses the sign-in." : "";
            void loadStatus();
          }}
        />
        {#if status && oauth}
          {const api = $derived(oauth)}
          <Button variant="ghost" size="sm" class="sign-out" onclick={() => signOut(api)}>Sign out</Button>
        {/if}
      {:else if kind === "keyring"}
        {#if preset}
          <Button variant="outline" size="sm" class="preset" onclick={() => usePreset(preset)}>
            Fill in {cli}'s item ({preset})
          </Button>
        {/if}
      {:else if kind !== "env" && kind !== "command"}
        <!-- The own entry: the same branch as the panel's last one. -->
        <Button variant="outline" size="sm" onclick={saveToken} disabled={pasted.trim() === ""}>Save token</Button>
        <Button variant="ghost" size="sm" onclick={forgetToken}>Forget</Button>
      {/if}
      <!-- Not for a sign-in the file already uses: a successful sign-in writes its
           source itself, so the button would only rewrite what is there. -->
      {#if !(kind === "oauth" && fileHasThisSignIn)}
        <Button variant="secondary" size="sm" class="apply" onclick={apply}>Use this source</Button>
      {/if}
    </div>

    {#if message}
      <p class={["message m-0", HINT]}>{message}</p>
    {/if}
    {#if current.kind === "command"}
      <!-- ⚠ The confirmation is one moment; this is the standing fact. The
           dialog is also only a GUI courtesy — the core runs whatever the file
           says, however the file came to say it — so the account that does it
           says so on the form for as long as it is true. -->
      <p class="warning text-tone-amber text-ui-meta m-0">
        This account runs <code>{current.command}</code> on every token refresh.
      </p>
    {/if}
  </div>
</div>
