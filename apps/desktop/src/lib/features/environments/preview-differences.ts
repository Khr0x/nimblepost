import type { ResolvedVariable } from '$lib/desktop/api';

export function variableDifference(left: ResolvedVariable | undefined, right: ResolvedVariable | undefined) {
  if (!left || !right) return { label: 'Reference differs', valueChanged: true, sourceChanged: false };

  const availabilityChanged = left.missing !== right.missing;
  const setupChanged = left.secret !== right.secret;
  const visibilityChanged = !!left.sensitive !== !!right.sensitive;
  const publicValueChanged = !left.secret && !right.secret && !left.sensitive && !right.sensitive && !left.missing && !right.missing && left.value !== right.value;
  const valueChanged = availabilityChanged || setupChanged || visibilityChanged || publicValueChanged;
  const sourceChanged = left.scope !== right.scope || (left.scope !== 'environment' && left.path !== right.path);
  if (!valueChanged && !sourceChanged) return null;

  let label = 'Source differs';
  if (availabilityChanged) label = 'Missing value';
  else if (setupChanged) label = 'Secret setup differs';
  else if (visibilityChanged) label = 'Visibility differs';
  else if (publicValueChanged) label = 'Value differs';
  return { label, valueChanged, sourceChanged };
}
