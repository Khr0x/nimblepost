import assert from 'node:assert/strict';
import { test } from 'node:test';
import { invalidateGitIndex } from '../../src/lib/features/collections/git-index.ts';

test('an index mutation refreshes sibling panels for that Git repository', () => {
  const panels = [
    { id: 'child', repoRoot: '/repo', filesVersion: 7 },
    { id: 'parent', repoRoot: '/repo', filesVersion: 1 },
    { id: 'nested-repository', repoRoot: '/repo/other', filesVersion: 4 },
    { id: 'unloaded', repoRoot: null, filesVersion: 0 },
  ];
  invalidateGitIndex(panels, '/repo', 'child');
  assert.deepEqual(panels.map(panel => panel.filesVersion), [7, 2, 4, 0]);
  invalidateGitIndex(panels, '/repo', 'parent');
  assert.deepEqual(panels.map(panel => panel.filesVersion), [8, 2, 4, 0]);
});
