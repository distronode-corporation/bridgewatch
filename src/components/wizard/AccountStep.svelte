<!--
SPDX-FileCopyrightText: Distronode Corporation

SPDX-License-Identifier: Apache-2.0
-->

<script lang="ts">
  /** Step 1: provider, instance, token source, "Test connection". */
  import { Button } from "$lib/components/ui/button/index.js";
  import { Input } from "$lib/components/ui/input/index.js";
  import { Label } from "$lib/components/ui/label/index.js";
  import { Badge } from "$lib/components/ui/badge/index.js";
  import * as Alert from "$lib/components/ui/alert/index.js";
  import FieldMessage from "./FieldMessage.svelte";
  import DeviceSignIn from "../DeviceSignIn.svelte";
  import type { CliTokenDetection, Identity, Provider } from "./api";
  import { baseUrlOf, type Draft, type SignInStart, type StepErrors, type TokenMode } from "./model";
  import type { OAuthApi, OAuthAvailability, SignedIn } from "../../lib/oauth";
  import { cliName, providerName } from "../../lib/providers";
  import { cn } from "$lib/components/ui/utils.js";

  interface Props {
    draft: Draft;
    errors: StepErrors;
    /** What detection found for the provider's CLI (glab or gh). */
    cli: CliTokenDetection | null;
    identity: Identity | null;
    testing: boolean;
    testError: string | null;
    onTest: () => void;
    /** The instance address settled (radio change or URL blur): re-detect the CLI's token. */
    onInstanceChange: () => void;
    /** The provider radio changed. */
    onProviderChange: (provider: Provider) => void;
    /** Sign-in commands; absent (a test, a browser) means no sign-in is offered. */
    oauth?: OAuthApi;
    /** Whether sign-in is offered for this instance and client id. */
    availability?: OAuthAvailability | null;
    /** A sign-in finished, with the instance, client id and account name it STARTED with. */
    onSignedIn?: (signed: SignedIn, started: SignInStart) => void;
    /** The typed client id changed. */
    onClientIdChange?: () => void;
    /** The user picked a token source: the wizard stops preselecting one. */
    onModePick?: () => void;
  }

  let {
    draft = $bindable(),
    errors,
    cli,
    identity,
    testing,
    testError,
    onTest,
    onInstanceChange,
    onProviderChange,
    oauth,
    availability = null,
    onSignedIn,
    onClientIdChange,
    onModePick,
  }: Props = $props();

  /** "Sign in with ..." is offered when a client id exists, built in or typed, or is already chosen. */
  const offerSignIn = $derived(!!oauth && (availability?.available === true || draft.tokenMode === "oauth"));
  const signInName = $derived(`Sign in with ${providerName(draft.provider)}`);
  /** Sign-in is the chosen access: its panel replaces the token hint and fields. */
  const signingIn = $derived(draft.tokenMode === "oauth");
  /** The own-application box starts open where only a typed client id will do, or one is typed. */
  const clientIdOpen = $derived(draft.oauthClientId.trim() !== "" || availability?.needs_client_id === true);

  const github = $derived(draft.provider === "github");
  const cliTool = $derived(cliName(draft.provider));

  /**
   * What the sign-in in progress started with. ⛔ The wizard judges a finished
   * sign-in by THIS, not by what the form says by then: the instance, the
   * client id and the account name can all change while the code is pending.
   * `account` is the name the sign-in is stored under.
   */
  let started: SignInStart = { base: "", clientId: "", account: "" };

  /** Offer the keyring option when detection found the CLI's item, or when re-running on a config that already uses one. */
  const cliFound = $derived(cli?.status === "found" || draft.cliSource !== null);

  const PROVIDERS: { value: Provider; label: string }[] = [
    { value: "gitlab", label: "GitLab" },
    { value: "github", label: "GitHub Actions" },
  ];

  const modes = $derived<{ value: TokenMode; radio: string; label: string; hint: string }[]>([
    {
      value: "cli",
      radio: cliTool,
      label: `Use ${cliTool}'s token`,
      hint: github
        ? "Found in the system keychain; bridgewatch reads gh's active account where gh keeps it, so gh auth switch carries over."
        : "Found in the system keychain; bridgewatch reads it where glab keeps it.",
    },
    {
      value: "paste",
      radio: "paste",
      label: "Paste a token",
      hint: "Stored in bridgewatch's own keychain entry, never in config.toml.",
    },
    { value: "env", radio: "env", label: "Environment variable", hint: "Only the variable's NAME goes in the file." },
    {
      value: "command",
      radio: "command",
      label: "Run a command",
      hint: github
        ? "Its output is the token, e.g. gh auth token. You will be asked before it runs."
        : "Its output is the token, e.g. pass gitlab/pat. You will be asked before it runs.",
    },
  ]);

  /** What the token must be allowed to do, said before anyone pastes one. */
  const needs = $derived(
    github
      ? "A classic token needs the repo scope for a private repository (none for a public one); a fine-grained token needs Actions: read and Metadata: read."
      : "The token needs the read_api scope.",
  );

  const kindWord = (identity: Identity) => {
    switch (identity.token.kind) {
      case "personal":
        return "personal token";
      case "project":
        return "project token";
      case "group":
        return "group token";
      case "service_account":
        return "service account";
      default:
        return "token";
    }
  };

  /** The chosen method's card is on show, so its message renders inside it. */
  const chosenCardShown = $derived(
    draft.tokenMode === "oauth" ? offerSignIn : draft.tokenMode === "cli" ? cliFound : true,
  );

  /** An access method's card; the chosen one is outlined in the primary colour. */
  const cardClass = (chosen: boolean) =>
    cn(
      "rounded-lg border p-3 transition-colors",
      chosen ? "border-primary bg-primary/5" : "border-border hover:bg-muted/40",
    );
  /** 16px, so the controls under it line up at pl-6; the ring shows only for the keyboard. */
  const RADIO =
    "accent-primary focus-visible:outline-ring mt-px size-4 shrink-0 rounded-full focus-visible:outline-2 focus-visible:outline-offset-2";

  function selectMode(mode: TokenMode) {
    draft.tokenMode = mode;
    onModePick?.();
    // A source already set (a config's own keyring item, or the detected one) stays (#130).
    if (mode === "cli" && cli?.status === "found" && draft.cliSource === null) draft.cliSource = cli.source;
  }
</script>

<div class="flex flex-col gap-4">
  <fieldset class="flex flex-col gap-2">
    <legend class="mb-1 font-medium">CI provider</legend>
    {#each PROVIDERS as provider (provider.value)}
      <label class="flex items-center gap-2">
        <input
          type="radio"
          name="provider"
          value={provider.value}
          class="accent-primary"
          checked={draft.provider === provider.value}
          onchange={() => onProviderChange(provider.value)}
        />
        {provider.label}
      </label>
    {/each}
  </fieldset>

  <fieldset class="flex flex-col gap-2">
    <legend class="mb-1 font-medium">{github ? "GitHub host" : "GitLab instance"}</legend>
    <label class="flex items-center gap-2">
      <input
        type="radio"
        name="instance"
        value="hosted"
        class="accent-primary"
        checked={draft.instance === "hosted"}
        onchange={() => {
          draft.instance = "hosted";
          onInstanceChange();
        }}
      />
      {github ? "github.com" : "gitlab.com"}
    </label>
    <label class="flex items-center gap-2">
      <input
        type="radio"
        name="instance"
        value="self-managed"
        class="accent-primary"
        checked={draft.instance === "self-managed"}
        onchange={() => {
          draft.instance = "self-managed";
          if (draft.selfManagedUrl.trim()) onInstanceChange();
        }}
      />
      {github ? "GitHub Enterprise" : "Self-managed"}
    </label>
    {#if draft.instance === "self-managed"}
      <div class="flex flex-col gap-1 pl-6">
        <Label for="wizard-base-url" class="sr-only">Instance URL</Label>
        <Input
          id="wizard-base-url"
          name="base_url"
          type="url"
          placeholder={github ? "https://github.example.com" : "https://gitlab.example.com"}
          bind:value={draft.selfManagedUrl}
          onblur={onInstanceChange}
          aria-invalid={errors.base_url ? "true" : undefined}
          aria-describedby="wizard-base-url-msg"
        />
        <FieldMessage
          id="wizard-base-url-msg"
          message={errors.base_url}
          hint={github
            ? "Enterprise Server: the address you browse to (its API is /api/v3 there). GHE.com: the api. address."
            : undefined}
        />
      </div>
    {/if}
  </fieldset>

  <!-- The access methods are cards: a native radio group (one name, inside
       one fieldset), so arrow keys move the choice and Tab goes from the
       chosen radio straight into its controls, which sit inside its card. -->
  <fieldset
    class="flex flex-col gap-2"
    aria-describedby={signingIn ? "wizard-token-msg" : "wizard-token-needs wizard-token-msg"}
  >
    <legend class="mb-1 font-medium">Access</legend>
    <!-- What a token must be allowed to do: said for the token choices only,
         since a sign-in asks for exactly what it needs on the provider's page. -->
    {#if !signingIn}
      <p id="wizard-token-needs" class="text-muted-foreground text-xs" data-slot="token-needs">{needs}</p>
    {/if}
    {#if offerSignIn}
      <!-- First, and the recommended way: nothing to create, copy or paste
           but a short code, and the tokens renew themselves. -->
      <div class={cardClass(signingIn)} data-slot="access-card" data-state={signingIn ? "checked" : "unchecked"}>
        <label class="flex cursor-pointer items-start gap-2">
          <input
            type="radio"
            name="token-mode"
            value="oauth"
            class={RADIO}
            checked={draft.tokenMode === "oauth"}
            onchange={() => selectMode("oauth")}
          />
          <span class="flex min-w-0 flex-col gap-1">
            <span class="flex flex-wrap items-center gap-x-2 gap-y-1"
              >{signInName} <Badge variant="secondary">Recommended</Badge></span
            >
            <span class="text-muted-foreground text-xs"
              >Approve bridgewatch in your browser with a short code. The sign-in is kept in the system keychain and
              renews itself.</span
            >
          </span>
        </label>
        <!-- The chosen sign-in's button sits in its own card, before the alternatives. -->
        {#if signingIn && oauth}
          <div class="flex flex-col gap-2 pt-3 pl-6" data-slot="oauth-panel">
            {#if draft.oauthLogin}
              <p class="m-0" data-slot="oauth-signed-in">
                Signed in as <span class="font-mono">@{draft.oauthLogin}</span>.
              </p>
            {:else if draft.oauthStored}
              <p class="text-muted-foreground m-0 text-xs" data-slot="oauth-stored">
                This account is already signed in. Sign in again only to replace it.
              </p>
            {/if}
            <DeviceSignIn
              api={oauth}
              variant={draft.oauthLogin || draft.oauthStored ? "outline" : "default"}
              request={() => {
                // ⛔ Stored under the name the form shows NOW, never a name an
                // earlier sign-in was made under: on a re-run, or after signing
                // in, renaming and signing in again, that name is not saved.
                started = { base: baseUrlOf(draft), clientId: draft.oauthClientId.trim(), account: draft.account.trim() };
                return {
                  account: started.account,
                  provider: draft.provider,
                  base_url: started.base,
                  client_id: started.clientId || null,
                };
              }}
              label={draft.oauthLogin || draft.oauthStored ? "Sign in again" : signInName}
              disabled={!draft.account.trim()}
              onsignedin={(signed) => onSignedIn?.(signed, started)}
            />
            <FieldMessage id="wizard-token-msg" message={errors.token} />
          </div>
        {/if}
      </div>
    {/if}
    {#each modes as mode (mode.value)}
      {#if mode.value !== "cli" || cliFound}
        {const chosen = $derived(draft.tokenMode === mode.value)}
        <div class={cardClass(chosen)} data-slot="access-card" data-state={chosen ? "checked" : "unchecked"}>
          <label class="flex cursor-pointer items-start gap-2">
            <input
              type="radio"
              name="token-mode"
              value={mode.radio}
              class={RADIO}
              checked={chosen}
              onchange={() => selectMode(mode.value)}
            />
            <span class="flex min-w-0 flex-col gap-1">
              <span>{mode.label}</span>
              <span class="text-muted-foreground text-xs">{mode.hint}</span>
            </span>
          </label>
          {#if chosen && (mode.value !== "cli" || errors.token)}
            <div class="flex flex-col gap-1 pt-3 pl-6" data-slot="access-controls">
              {#if mode.value === "paste"}
                <Label for="wizard-secret" class="sr-only">Access token</Label>
                <Input
                  id="wizard-secret"
                  name="secret"
                  type="password"
                  autocomplete="off"
                  spellcheck={false}
                  placeholder={draft.ownStored
                    ? "Leave empty to keep the stored token"
                    : github
                      ? "ghp_… or github_pat_…"
                      : "glpat-…"}
                  bind:value={draft.secret}
                  aria-invalid={errors.token ? "true" : undefined}
                  aria-describedby="wizard-token-msg"
                />
                {#if draft.ownStoredFor && !draft.ownStored}
                  <p class="text-muted-foreground m-0 text-xs" data-slot="own-moved">
                    The stored token stays with {draft.ownStoredFor}; paste one for {baseUrlOf(draft)}.
                  </p>
                {/if}
              {:else if mode.value === "env"}
                <Label for="wizard-env" class="sr-only">Environment variable name</Label>
                <Input
                  id="wizard-env"
                  name="env"
                  placeholder={github ? "GITHUB_TOKEN" : "GITLAB_TOKEN"}
                  spellcheck={false}
                  class="font-mono"
                  bind:value={draft.envVar}
                  aria-invalid={errors.token ? "true" : undefined}
                  aria-describedby="wizard-token-msg"
                />
              {:else if mode.value === "command"}
                <Label for="wizard-command" class="sr-only">Command that prints the token</Label>
                <Input
                  id="wizard-command"
                  name="command"
                  placeholder={github ? "gh auth token" : "pass gitlab/pat"}
                  spellcheck={false}
                  class="font-mono"
                  bind:value={draft.commandText}
                  aria-invalid={errors.token ? "true" : undefined}
                  aria-describedby="wizard-token-msg"
                />
              {/if}
              <FieldMessage id="wizard-token-msg" message={errors.token} />
            </div>
          {/if}
        </div>
      {/if}
    {/each}
    <!-- A chosen method with no card on show (sign-in chosen where none is
         offered, or a CLI token no longer found) still says what is wrong. -->
    {#if !chosenCardShown}
      <FieldMessage id="wizard-token-msg" message={errors.token} />
    {/if}
    {#if oauth}
      <details class="text-xs" open={clientIdOpen} data-slot="oauth-own-app">
        <summary class="text-muted-foreground cursor-pointer">Sign in with an OAuth application of your own</summary>
        <div class="flex flex-col gap-1 pt-2 pl-4">
          <Label for="wizard-oauth-client-id" class="text-xs">Client id</Label>
          <Input
            id="wizard-oauth-client-id"
            name="oauth_client_id"
            class="w-full max-w-72 font-mono"
            spellcheck={false}
            autocomplete="off"
            placeholder={availability?.builtin ? "empty: bridgewatch's own" : "client id"}
            bind:value={draft.oauthClientId}
            oninput={() => onClientIdChange?.()}
          />
          <span class="text-muted-foreground max-w-[60ch]" data-slot="oauth-client-id-hint">
            {#if github}
              A GitHub App on {availability?.host ?? "your server"} with "Enable Device Flow" ticked. A client id is not a
              secret; there is no client secret.
            {:else}
              An application on {availability?.host ?? "your instance"} that is not confidential, with the read_api scope.
              Needs GitLab 17.9 or later.
            {/if}
          </span>
        </div>
      </details>
    {/if}
  </fieldset>

  <div class="flex flex-col gap-1">
    <Label for="wizard-account">Account name</Label>
    <Input
      id="wizard-account"
      name="account"
      class="w-full max-w-48 font-mono"
      bind:value={draft.account}
      oninput={() => (draft.accountEdited = true)}
      aria-invalid={errors.account ? "true" : undefined}
      aria-describedby="wizard-account-msg"
    />
    <FieldMessage
      id="wizard-account-msg"
      message={errors.account}
      hint="The [accounts.…] key in config.toml. Any short name."
    />
  </div>

  <div class="flex flex-col gap-2">
    <div>
      <Button variant="outline" size="sm" onclick={onTest} disabled={testing} data-action="test-connection">
        {testing ? "Testing…" : "Test connection"}
      </Button>
    </div>
    {#if testError}
      <Alert.Root variant="destructive" data-slot="test-error">
        <Alert.Title>Could not connect</Alert.Title>
        <Alert.Description>{testError}</Alert.Description>
      </Alert.Root>
    {:else if identity}
      <Alert.Root data-slot="identity">
        <Alert.Title class="flex flex-wrap items-center gap-x-2 gap-y-1">
          Connected as <span class="font-mono">@{identity.username}</span>
          {#if identity.name}<span class="text-muted-foreground font-normal">({identity.name})</span>{/if}
          <Badge variant="secondary">{kindWord(identity)}</Badge>
        </Alert.Title>
        <Alert.Description>
          {#if identity.scopes.length > 0}
            <span class="block">Scopes: {identity.scopes.join(", ")}</span>
          {:else if github && identity.token.kind === "unknown"}
            <span class="block" data-slot="scopes-unknown"
              >Scopes: not reported. GitHub lists them only for a classic token, so a fine-grained token cannot be
              checked here; it needs Actions: read and Metadata: read.</span
            >
          {/if}
          {#if identity.expires_at}
            <span class="block">Expires {identity.expires_at}</span>
          {/if}
          {#if identity.token.kind === "project"}
            <span class="block">A project token cannot list projects; you will type the project on the next step.</span>
          {/if}
          {#each identity.warnings as warning (warning)}
            <span class="text-tone-amber block">{warning}</span>
          {/each}
        </Alert.Description>
      </Alert.Root>
    {/if}
  </div>
</div>
