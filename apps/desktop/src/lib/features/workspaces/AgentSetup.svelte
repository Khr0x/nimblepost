<script lang="ts">
  import { onMount, tick } from 'svelte';
  import * as Alert from '$lib/components/ui/alert';
  import { Label } from '$lib/components/ui/label';
  import * as Select from '$lib/components/ui/select';
  import { Textarea } from '$lib/components/ui/textarea';
  import { Button } from '$lib/components/ui/button';
  import * as Dialog from '$lib/components/ui/dialog';
  import { api, type AccessSetup, type AgentClient, type AgentCommands, type AgentRegistration, type ClaudeScope, type ClaudeSetup, type McpAccess } from '$lib/desktop/api';

  let { client, onclose, trigger }: {
    client: { name: AgentClient; logo: string };
    onclose: () => void;
    trigger: HTMLButtonElement | null;
  } = $props();

  const accessOptions = [
    { value: 'browse', label: 'Browse and prepare drafts' },
    { value: 'requests', label: 'Run requests and read responses' },
    { value: 'full', label: 'Full access' },
  ] satisfies { value: McpAccess; label: string }[];
  const scopeOptions = [
    { value: 'user', label: 'All projects' },
    { value: 'project', label: 'One project' },
  ] satisfies { value: ClaudeScope; label: string }[];

  let busy = $state(false);
  let registration = $state<AgentRegistration | null>(null);
  let issue = $state('');
  let userIssue = $state('');
  let userSetup = $state<AccessSetup | null>(null);
  let projectSetup = $state<ClaudeSetup | null>(null);
  let commands = $state<AgentCommands | null>(null);
  let userAccess = $state<McpAccess>('browse');
  let projectAccess = $state<McpAccess>('browse');
  let claudeScope = $state<ClaudeScope>('user');
  let isClaude = $derived(client.name === 'Claude Code');
  let canSelectAccess = $derived(client.name !== 'OpenCode');
  let claudeProjectScope = $derived(isClaude && claudeScope === 'project');
  let setup = $derived(claudeProjectScope ? projectSetup : userSetup);
  let access = $derived(claudeProjectScope ? projectAccess : userAccess);
  let updating = $derived(setup?.access != null);
  let projectScoped = $derived(client.name === 'OpenCode' || claudeProjectScope);
  let chooseProject = $derived(client.name === 'OpenCode' || (claudeProjectScope && !projectSetup));
  let action = $derived(chooseProject ? 'Choose project…' : updating ? 'Update access' : 'Connect');
  let terminalCommand = $derived(canSelectAccess
    ? (setup?.commands ?? (claudeProjectScope ? commands?.claudeProject : undefined))?.[access]
    : commands?.opencode);
  let visibleIssue = $derived(issue || (!projectScoped ? userIssue : ''));
  let copied = $state(false);
  let connectButton = $state<HTMLButtonElement | null>(null);
  let doneButton = $state<HTMLButtonElement | null>(null);
  let accessSelect = $state<HTMLButtonElement | null>(null);
  let scopeSelect = $state<HTMLButtonElement | null>(null);

  onMount(() => {
    if (canSelectAccess) {
      const load = isClaude ? api.claudeConnectionSetup('user') : api.codexConnectionSetup();
      load.then(result => {
        userAccess = result?.access ?? 'browse';
        userSetup = result;
      }).catch(error => { userIssue = String(error); });
    }
    if (client.name !== 'Codex') {
      api.agentConnectionCommands().then(result => { commands = result; }).catch(error => { issue = String(error); });
    }
  });

  async function copyCommand() {
    const command = terminalCommand;
    if (!command) return;
    issue = '';
    try { await navigator.clipboard.writeText(command); copied = command === terminalCommand; }
    catch { issue = 'Select the terminal command and copy it to your clipboard.'; }
  }

  async function selectClaudeProject() {
    if (busy) return;
    busy = true;
    issue = '';
    try {
      const result = await api.claudeConnectionSetup('project');
      if (result) {
        projectAccess = result.access ?? (projectSetup ? 'browse' : projectAccess);
        projectSetup = result;
        copied = false;
      }
    }
    catch (error) { issue = String(error); }
    finally {
      busy = false;
      await tick();
      connectButton?.focus();
    }
  }

  async function connect() {
    if (busy) return;
    if (claudeProjectScope && !projectSetup) {
      await selectClaudeProject();
      return;
    }
    busy = true;
    issue = '';
    try {
      registration = await api.registerAgent(client.name,
        canSelectAccess ? access : undefined,
        isClaude ? claudeScope : undefined,
        claudeProjectScope ? projectSetup?.project ?? undefined : undefined);
    }
    catch (error) { issue = String(error); }
    finally {
      busy = false;
      await tick();
      (registration ? doneButton : connectButton)?.focus();
    }
  }
</script>

<Dialog.Root open={true} onOpenChange={(open) => { if (!open && !busy) onclose(); }}>
  <Dialog.Content class="max-h-[85dvh] overflow-y-auto sm:max-w-[460px] motion-reduce:animate-none" showCloseButton={false}
    onEscapeKeydown={(event) => { if (busy) event.preventDefault(); }}
    onInteractOutside={(event) => { if (busy) event.preventDefault(); }}
    onOpenAutoFocus={(event) => { event.preventDefault(); (scopeSelect ?? (accessSelect?.disabled ? doneButton : accessSelect) ?? connectButton)?.focus(); }}
    onCloseAutoFocus={(event) => { event.preventDefault(); trigger?.focus(); }}>
    <Dialog.Header heading={updating ? `Update ${client.name} access` : `Connect to ${client.name}`} {onclose} closeDisabled={busy}>
      {#snippet leading()}
        <img src={client.logo} alt="" width="20" height="20" class={['size-[20px] shrink-0', client.name === 'OpenCode' && 'dark:invert']} />
      {/snippet}
      <Dialog.Description>
        {#if canSelectAccess}
          Choose what {client.name} can do across your NimblePost workspaces.
        {:else}
          {client.name} can browse your local workspaces and prepare in-memory drafts. Running requests, reading response bodies, saving changes, and enabling scripts require separate MCP launch options.
        {/if}
      </Dialog.Description>
    </Dialog.Header>
    {#if registration}
      <Alert.Root role="status">
        <Alert.Title>{updating ? 'Access updated' : 'Connection configured'}</Alert.Title>
        <Alert.Description><code class="select-all break-all">{registration.configFile}</code></Alert.Description>
      </Alert.Root>
      <p>
        {#if client.name === 'OpenCode'}
          Open a new OpenCode session in the selected project.
        {:else if client.name === 'Claude Code'}
          {#if projectScoped}
            Open the selected project in Claude Code, approve the project server when prompted and check <code>/mcp</code>.
          {:else}
            Start a new local session in Claude Code or in Claude Desktop’s Code tab. In the terminal, use <code>/mcp</code> to check the connection.
          {/if}
        {:else}
          Open a new Codex session and check <code>/mcp</code>.
        {/if}
      </p>
    {:else}
      {#if isClaude}
        <div class="grid gap-2">
          <Label id="claude-scope-label" for="claude-scope">Scope</Label>
          <Select.Root type="single" items={scopeOptions} bind:value={claudeScope} disabled={busy}
            allowDeselect={false} onValueChange={() => { copied = false; issue = ''; }}>
            <Select.Trigger id="claude-scope" aria-labelledby="claude-scope-label" bind:ref={scopeSelect} class="w-full">
              <Select.Value />
            </Select.Trigger>
            <Select.Content class="z-[60]">
              {#each scopeOptions as option (option.value)}
                <Select.Item {...option} />
              {/each}
            </Select.Content>
          </Select.Root>
        </div>
        {#if claudeProjectScope && projectSetup?.project}
          <div class="flex min-w-0 items-center justify-between gap-2">
            <span class="min-w-0 break-all text-muted-foreground">{projectSetup.project}</span>
            <Button variant="outline" size="sm" disabled={busy} onclick={selectClaudeProject}>Change project…</Button>
          </div>
        {:else if claudeProjectScope}
          <p class="text-muted-foreground">Choose the folder you open in Claude Code. NimblePost uses its <code>.mcp.json</code>.</p>
        {/if}
      {/if}
      {#if canSelectAccess}
        <div class="grid gap-2">
          <Label id="agent-access-label" for="agent-access">Access</Label>
          <Select.Root type="single" items={accessOptions} value={access} disabled={busy || (!setup && !claudeProjectScope)}
            allowDeselect={false} onValueChange={(value) => {
              if (claudeProjectScope) projectAccess = value as McpAccess;
              else userAccess = value as McpAccess;
              copied = false;
            }}>
            <Select.Trigger id="agent-access" aria-labelledby="agent-access-label" bind:ref={accessSelect} class="w-full">
              <Select.Value />
            </Select.Trigger>
            <Select.Content class="z-[60]">
              {#each accessOptions as option (option.value)}
                <Select.Item {...option} />
              {/each}
            </Select.Content>
          </Select.Root>
        </div>
        <p class="text-muted-foreground">
          {#if access === 'browse'}
            {client.name} can browse workspaces and edit in-memory drafts.
          {:else}
            {client.name} can browse, prepare drafts, and send requests to any HTTP or HTTPS API and read their responses.
            {#if access === 'full'}
              It can also save or delete items where writes are allowed. Scripts require opt-in for each request.
            {/if}
          {/if}
        </p>
        {#if isClaude && access === 'full'}
          <p class="text-xs text-muted-foreground">Choose a collection base folder in NimblePost Settings to let Claude Code create collections there.</p>
        {/if}
      {:else}
        <p>Choose a project. Its <code>opencode.json or opencode.jsonc</code> configuration will include this computer’s application path.</p>
      {/if}
    {/if}
    {#if !registration && terminalCommand}
      <div class="grid gap-2">
        <div class="flex items-center justify-between gap-2">
          <Label for="agent-command">{updating ? 'Update access from terminal' : 'Terminal command'}</Label>
          <Button variant="outline" size="sm" disabled={busy} onclick={copyCommand}>{copied ? 'Copied' : 'Copy command'}</Button>
        </div>
        <Textarea id="agent-command" readonly spellcheck={false} rows={2}
          class="resize-none font-mono text-xs" value={terminalCommand} />
        {#if projectScoped}
          <p class="text-xs text-muted-foreground">
            {client.name === 'OpenCode' ? 'Run from your project folder using OpenCode 2.' : 'Run from your project folder.'}
          </p>
        {/if}
      </div>
    {/if}
    {#if visibleIssue}
      <Alert.Root variant="destructive">
        <Alert.Description class="break-words">{visibleIssue}</Alert.Description>
      </Alert.Root>
    {/if}
    <div class="flex flex-wrap justify-end gap-2">
      <Button bind:ref={doneButton} variant={registration ? 'default' : 'ghost'} disabled={busy} onclick={onclose}>{registration ? 'Done' : 'Cancel'}</Button>
      {#if !registration}
        <Button bind:ref={connectButton} disabled={busy || (canSelectAccess && !claudeProjectScope && !setup)} onclick={connect}>{busy ? (updating ? 'Updating…' : 'Connecting…') : action}</Button>
      {/if}
    </div>
  </Dialog.Content>
</Dialog.Root>
