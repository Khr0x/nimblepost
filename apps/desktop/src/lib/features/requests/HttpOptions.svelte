<script lang="ts">
  import { Input } from '$lib/components/ui/input';
  import * as Select from '$lib/components/ui/select';
  import type { DefaultsSource } from '$lib/desktop/api';
  import { inheritsOption, numericOptions } from './http-options';

  let { id, settings, path, disabled, invalid, sources, onedit }: {
    id: string; settings?: Record<string, unknown>; path: string[]; disabled: boolean;
    invalid: readonly (typeof numericOptions)[number][]; sources?: DefaultsSource[];
    onedit: (path: string[], value: unknown) => void;
  } = $props();
  const nearestSources = $derived(sources ? [...sources].reverse() : undefined);
  const redirectSource = $derived(sourceFor('followRedirects'));
  const inheritedRedirects = $derived(redirectSource?.httpOptions?.followRedirects !== false);
  const redirects = $derived([
    { value: 'inherit', label: sources ? (inheritedRedirects ? 'Inherit · Same-origin' : 'Inherit · Off') : 'Inherit' },
    { value: 'follow', label: 'Same-origin only' },
    { value: 'stop', label: 'Do not follow' },
  ]);
  const redirectPolicy = $derived(settings?.followRedirects === true ? 'follow' : settings?.followRedirects === false ? 'stop' : 'inherit');
  const showLimit = $derived((redirectPolicy === 'follow' || (redirectPolicy === 'inherit' && inheritedRedirects))
    || invalid.some(option => option.name === 'maxRedirects'));

  function sourceFor(name: string) {
    return nearestSources?.find(scope => scope.options.includes(name));
  }

  function inheritsCurrent(name: string) {
    return inheritsOption(name, settings?.[name]) && !invalid.some(option => option.name === name);
  }

  function setOption(name: string, value: number | boolean | string) {
    const previous = settings?.[name];
    if (previous !== value && !(value === 'inherit' && inheritsCurrent(name))) onedit([...path, name], value);
  }
  function setNumericOption(name: string, text: string) {
    const value = text.trim();
    const number = Number(value);
    setOption(name, value === '' ? 'inherit' : /^\d+$/.test(value) && Number.isSafeInteger(number) ? number : value);
  }
  function numericValue(name: string) {
    const value = settings?.[name];
    return !inheritsCurrent(name) && (typeof value === 'string' || typeof value === 'number') ? String(value) : '';
  }
</script>

{#snippet source(file: string, name: string)}
  <span id={id + '-' + name + '-source'} class="option-source" title={file}>{file}</span>
{/snippet}

{#snippet numeric(option: (typeof numericOptions)[number])}
  {@const owner = sourceFor(option.name)}
  {@const inherited = owner?.httpOptions?.[option.name]}
  {@const showSource = owner && inheritsCurrent(option.name)}
  {@const placeholder = inherited ? 'Inherit · ' + inherited : sources && !owner ? 'Default · ' + option.defaultLabel : 'Inherit'}
  <label for={id + '-' + option.name}>{option.label}</label>
  <div class="option-field">
    <Input id={id + '-' + option.name} inputmode="numeric" {placeholder} {disabled}
      aria-describedby={showSource ? id + '-' + option.name + '-source' : undefined}
      aria-invalid={invalid.some(row => row.name === option.name)}
      value={numericValue(option.name)} oninput={(event) => setNumericOption(option.name, event.currentTarget.value)} />
    {#if showSource}{@render source(owner.path, option.name)}{/if}
  </div>
{/snippet}

<div class="request-options">
  {@render numeric(numericOptions[0])}
  <label for={id + '-redirect-policy'}>Redirects</label>
  <div class="option-field">
    <Select.Root type="single" value={redirectPolicy} items={redirects} allowDeselect={false} {disabled}
      onValueChange={(value) => setOption('followRedirects', value === 'inherit' ? 'inherit' : value === 'follow')}>
      <Select.Trigger id={id + '-redirect-policy'} class="w-full"
        aria-describedby={redirectPolicy === 'inherit' && redirectSource ? id + '-followRedirects-source' : undefined}><Select.Value /></Select.Trigger>
      <Select.Content>
        {#each redirects as option (option.value)}
          <Select.Item value={option.value} label={option.label}>{option.label}</Select.Item>
        {/each}
      </Select.Content>
    </Select.Root>
    {#if redirectPolicy === 'inherit' && redirectSource}{@render source(redirectSource.path, 'followRedirects')}{/if}
  </div>
  {#if showLimit}{@render numeric(numericOptions[1])}{/if}
</div>

<style>
  .request-options { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 196px); align-items: start; gap: 10px 16px; max-width: 336px; padding-block: 14px 4px; }
  label { color: var(--text-secondary); font-size: 12px; padding-block: 8px 0; }
  .option-field { display: grid; min-width: 0; gap: 4px; }
  .option-source { color: var(--text-secondary); font-size: 11px; overflow-wrap: anywhere; }
</style>
