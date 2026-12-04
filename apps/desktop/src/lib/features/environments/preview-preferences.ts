const storageKey = 'nimblepost.requestPreview';
export const PREVIEW_MIN_WIDTH = 300;
export const PREVIEW_MAX_WIDTH = 840;

type PreviewPreferences = {
  compare: string | null;
  preferWide: boolean;
  preferredWidth: number | null;
};

export function readPreviewPreferences(): PreviewPreferences {
  const defaults = { compare: null, preferWide: false, preferredWidth: null };
  try {
    const saved = JSON.parse(localStorage.getItem(storageKey) ?? 'null');
    const width = saved?.preferredWidth;
    return {
      compare: typeof saved?.compare === 'string' ? saved.compare : null,
      preferWide: saved?.preferWide === true,
      preferredWidth: Number.isFinite(width) ? Math.max(PREVIEW_MIN_WIDTH, Math.min(PREVIEW_MAX_WIDTH, width)) : null,
    };
  } catch {
    return defaults;
  }
}

export function savePreviewPreferences(preferences: PreviewPreferences) {
  try { localStorage.setItem(storageKey, JSON.stringify(preferences)); }
  catch (error) { console.warn('Request preview preferences could not be saved.', error); }
}
