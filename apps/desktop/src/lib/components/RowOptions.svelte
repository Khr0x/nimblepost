<script lang="ts">
  import { Popover } from 'bits-ui';
  import { Settings } from '@lucide/svelte';
  import { buttonVariants } from '$lib/components/ui/button';
  import { Checkbox } from '$lib/components/ui/checkbox';
  import * as Select from '$lib/components/ui/select';
  import { Textarea } from '$lib/components/ui/textarea';

  let { item, name, type, required, sensitive, description, disabled, onchange }: {
    item: 'header' | 'parameter' | 'variable'; name: string; type?: string; required: boolean; sensitive: boolean; description: string; disabled: boolean;
    onchange: (key: 'type' | 'required' | 'sensitive' | 'description', value: string | boolean) => void;
  } = $props();
  const id = $props.id();
  const types = [
    { value: 'string', label: 'String' }, { value: 'number', label: 'Number' },
    { value: 'boolean', label: 'Boolean' }, { value: 'object', label: 'JSON' }, { value: 'null', label: 'Null' },
  ];
</script>

<Popover.Root>
  <Popover.Trigger type="button" {disabled} aria-label={`Settings for ${item} ${name}`} title="Row settings"
    class={buttonVariants({ variant: 'ghost', size: 'icon-sm', class: 'row-settings-trigger size-[28px]' })}>
    <Settings aria-hidden="true" />
  </Popover.Trigger>
  <Popover.Portal>
    <Popover.Content align="end" sideOffset={6} collisionPadding={8} hideWhenDetached role="dialog" aria-labelledby={`${id}-title`}
      class="tree-menu row-settings-popover">
      <div class="row-settings-fields">
        <h3 id={`${id}-title`}>{name}</h3>
        {#if type !== undefined}<div class="row-settings-type">
          <label for={`${id}-type`}>Type</label>
          <Select.Root type="single" value={type} items={types} allowDeselect={false} {disabled}
            onValueChange={(value) => onchange('type', value)}>
            <Select.Trigger id={`${id}-type`} class="h-7 w-full"><Select.Value /></Select.Trigger>
            <Select.Content>{#each types as option (option.value)}<Select.Item {...option}>{option.label}</Select.Item>{/each}</Select.Content>
          </Select.Root>
        </div>{/if}
        <label class="row-settings-toggle" for={`${id}-required`}>
          <Checkbox id={`${id}-required`} checked={required} {disabled} onCheckedChange={(checked) => onchange('required', checked)} />
          Required
        </label>
        <div>
          <label class="row-settings-toggle" for={`${id}-sensitive`}>
            <Checkbox id={`${id}-sensitive`} checked={sensitive} {disabled} aria-describedby={`${id}-sensitive-note`}
              onCheckedChange={(checked) => onchange('sensitive', checked)} />
            Sensitive
          </label>
          <p id={`${id}-sensitive-note`}>Masks the value. Still saved in YAML.</p>
        </div>
        <label class="row-settings-description" for={`${id}-description`}>Description
          <Textarea id={`${id}-description`} class="min-h-14" value={description} {disabled}
            oninput={(event) => onchange('description', event.currentTarget.value)} />
        </label>
      </div>
    </Popover.Content>
  </Popover.Portal>
</Popover.Root>

<style>
  :global(.row-settings-popover) { width: min(268px, calc(100vw - 16px)); }
  .row-settings-fields { display: grid; gap: 10px; padding: 7px; font-size: 12px; }
  h3 { margin: 0; font-size: 13px; font-weight: 600; overflow-wrap: anywhere; }
  .row-settings-type { display: grid; grid-template-columns: 1fr minmax(0, 138px); align-items: center; gap: 8px; }
  .row-settings-toggle { display: flex; align-items: center; gap: 8px; }
  .row-settings-description { display: grid; gap: 5px; }
  p { margin: 3px 0 0 24px; color: var(--text-muted); font-size: 11px; }
</style>
