export type ColorScheme = 'dark' | 'light';
export type Appearance = {
  mode: ColorScheme | 'system';
  palette: 'nimble' | 'ocean' | 'violet';
};

export const systemThemeQuery = '(prefers-color-scheme: dark)';

export function readAppearance(): Appearance {
  try {
    const mode = localStorage.getItem('nimblepost.theme');
    const palette = localStorage.getItem('nimblepost.palette');
    return {
      mode: mode === 'light' || mode === 'system' ? mode : 'dark',
      palette: palette === 'ocean' || palette === 'violet' ? palette : 'nimble',
    };
  } catch {
    return { mode: 'dark', palette: 'nimble' };
  }
}

export function resolveScheme(mode: Appearance['mode'], systemDark: boolean): ColorScheme {
  return mode === 'system' ? (systemDark ? 'dark' : 'light') : mode;
}

export function applyAppearance(scheme: ColorScheme, palette: Appearance['palette']) {
  const { dataset } = document.documentElement;
  if (dataset.theme !== scheme) dataset.theme = scheme;
  if (dataset.palette !== palette) dataset.palette = palette;
}

export function saveAppearance({ mode, palette }: Appearance) {
  try {
    localStorage.setItem('nimblepost.theme', mode);
    localStorage.setItem('nimblepost.palette', palette);
  } catch (error) {
    console.warn('Appearance preference could not be saved.', error);
  }
}
