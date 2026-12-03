export function invalidateGitIndex(
  panels: { id: string; repoRoot: string | null; filesVersion: number }[],
  repo: string,
  source: string,
) {
  for (const panel of panels) {
    if (panel.id !== source && panel.repoRoot === repo) panel.filesVersion++;
  }
}
