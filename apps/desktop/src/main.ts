import { mount, tick } from 'svelte';
import App from './App.svelte';
import './styles/app.css';
import { applyAppearance, readAppearance, resolveScheme, systemThemeQuery } from '$lib/layout/theme';
import { recordStage } from '$lib/desktop/native-profile';
const initialAppearance = readAppearance();
const systemTheme = window.matchMedia(systemThemeQuery);
applyAppearance(resolveScheme(initialAppearance.mode, systemTheme.matches), initialAppearance.palette);
if (import.meta.env.VITE_NATIVE_VALIDATION === '1') performance.mark('nimblepost:frontend-start');
mount(App, { target: document.getElementById('app')!, props: { initialAppearance, systemTheme } });
if (import.meta.env.VITE_NATIVE_VALIDATION === '1') {
  const started = performance.getEntriesByName('nimblepost:frontend-start')[0].startTime;
  void tick().then(() => recordStage('initial-dom-flush', started));
}
