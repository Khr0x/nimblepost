export function gitFilePath(root: string, relative: string): string {
  const separator = root.startsWith('/') ? '/' : '\\';
  return root + (root.endsWith(separator) ? '' : separator)
    + (separator === '/' ? relative : relative.replaceAll('/', separator));
}

export function isGitPathWithin(root: string, path: string): boolean {
  const separator = root.startsWith('/') ? '/' : '\\';
  return path === root || path.startsWith(root.endsWith(separator) ? root : root + separator);
}

export function gitDraftMatcher(root: string, paths: string[]) {
  const selected = new Set(paths.map(path => gitFilePath(root, path)));
  return (file: string | undefined) => file !== undefined && selected.has(file);
}
