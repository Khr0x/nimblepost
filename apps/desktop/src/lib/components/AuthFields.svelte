<script lang="ts">
  import type { VariablePreview } from '$lib/desktop/api';
  import type { Config } from '$lib/features/requests/draft';
  import VariableInput from './VariableInput.svelte';
  import * as Select from './ui/select';
  let { auth, path, idPrefix = 'request-auth', inDialog = false, disabled = false, variables = [], onvariableedit, onedit }: {
    auth: Config | string | undefined; path: string[]; idPrefix?: string; inDialog?: boolean; disabled?: boolean;
    variables?: VariablePreview[]; onvariableedit?: (name: string, value: string) => void;
    onedit: (path: string[], value: unknown) => void;
  } = $props();
  const authType = $derived(!auth || auth === 'inherit' ? 'inherit' : typeof auth === 'object' && typeof auth.type === 'string' ? auth.type : 'unsupported');
  const fields = $derived(auth && typeof auth === 'object' ? auth : {});
  const types = ['inherit', 'basic', 'bearer', 'apikey'];
  const options = $derived([...(!types.includes(authType) ? [{ value: authType, label: `${authType} (retained)` }] : []), ...types.map((value, index) => ({ value, label: ['Inherit', 'Basic', 'Bearer', 'API Key'][index] }))]);
  const fieldLabels = { username: 'Username', password: 'Password', token: 'Token', key: 'Name', value: 'Value' };
  const credentialFields = $derived(authType === 'basic' ? ['username', 'password'] as const
    : authType === 'bearer' ? ['token'] as const : authType === 'apikey' ? ['key', 'value'] as const : []);
  const placements = [{ value: 'header', label: 'Header' }, { value: 'query', label: 'Query' }];
  function setAuth(type: string) {
    if (!types.includes(type)) return;
    const next = type === 'inherit' ? 'inherit' : type === 'basic' ? { type, username: '', password: '{{password}}' } : type === 'bearer' ? { type, token: '{{token}}' } : { type, key: 'X-API-Key', value: '{{apiKey}}', placement: 'header' };
    onedit(path, next);
  }
</script>

<div class="authorization-fields">
  <div class="auth-layout">
    <div class="auth-type">
      <label for={`${idPrefix}-type`}>Type</label>
      <Select.Root type="single" value={authType} items={options} allowDeselect={false} {disabled} onValueChange={setAuth}>
        <Select.Trigger id={`${idPrefix}-type`} class="w-full" aria-label="Authorization type"><Select.Value /></Select.Trigger>
        <Select.Content portalProps={{ disabled: inDialog }}>
          {#each options as option}<Select.Item value={option.value} label={option.label}>{option.label}</Select.Item>{/each}
        </Select.Content>
      </Select.Root>
    </div>
    <div class="auth-details">
      {#if authType === 'inherit'}
        <p>Uses inherited authorization when available.</p>
      {:else if credentialFields.length}
        <div class="auth-rows">
          {#each credentialFields as field (field)}
            <div class="auth-row">
              <label for={`${idPrefix}-${field}`}>{fieldLabels[field]}</label>
              <VariableInput id={`${idPrefix}-${field}`} {variables} {onvariableedit} {disabled}
                type={['password', 'token', 'value'].includes(field) ? 'password' : 'text'}
                value={typeof fields[field] === 'string' ? fields[field] : ''}
                oninput={(event) => onedit([...path, field], event.currentTarget.value)}
                placeholder={fieldLabels[field]} autocomplete="off" />
            </div>
          {/each}
          {#if authType === 'apikey'}
            <div class="auth-row">
              <label for={`${idPrefix}-placement`}>Add to</label>
              <Select.Root type="single" value={fields.placement} items={placements} allowDeselect={false} {disabled}
                onValueChange={(value) => onedit([...path, 'placement'], value)}>
                <Select.Trigger id={`${idPrefix}-placement`} class="w-full"><Select.Value /></Select.Trigger>
                <Select.Content portalProps={{ disabled: inDialog }}>
                  {#each placements as option}<Select.Item value={option.value} label={option.label}>{option.label}</Select.Item>{/each}
                </Select.Content>
              </Select.Root>
            </div>
          {/if}
        </div>
      {:else}
        <p>This authorization type is retained. Choose a supported type to configure credentials.</p>
      {/if}
    </div>
  </div>
</div>

<style>
  .authorization-fields { container-type: inline-size; padding: 14px 0 16px; }
  .auth-layout { display: grid; grid-template-columns: 164px minmax(0, 1fr); gap: 20px; max-width: 800px; }
  .auth-type { display: grid; align-content: start; gap: 8px; min-width: 0; }
  .auth-details { min-width: 0; border-inline-start: 1px solid var(--border); padding-inline-start: 20px; }
  .auth-layout label { font-size: 12px; }
  .auth-layout p { margin: 0; color: var(--text-secondary); font-size: 12px; line-height: 1.5; }
  .auth-rows { display: grid; gap: 10px; }
  .auth-row { display: grid; grid-template-columns: 88px minmax(0, 1fr); gap: 12px; align-items: center; }

  @container (max-width: 540px) {
    .auth-layout { grid-template-columns: minmax(0, 1fr); gap: 12px; }
    .auth-type { max-width: 220px; }
    .auth-details { border-inline-start: 0; padding-inline-start: 0; border-block-start: 1px solid var(--border); padding-block-start: 12px; }
  }
</style>
