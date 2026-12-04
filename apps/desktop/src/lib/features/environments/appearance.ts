export const palette = [
  ['Red', '#e45357'], ['Orange', '#e48b3a'], ['Yellow', '#c8a33b'],
  ['Green', '#45a376'], ['Blue', '#5588dc'], ['Purple', '#a171d9'],
] as const;

export function environmentColor(value: unknown) {
  return typeof value === 'string' && /^(?:#[a-f\d]{3}|#[a-f\d]{6}|[a-z]+)$/i.test(value) ? value : undefined;
}
