import assert from 'node:assert/strict';
import { test } from 'node:test';
import { gitDraftMatcher, gitFilePath } from '../../src/lib/features/collections/git-drafts.ts';

test('git draft matching compares the actual file across nested collection roots', () => {
  for (const parent of ['/collections/parent', 'C:\\collections\\parent']) {
    const child = gitFilePath(parent, 'child');
    const selection = gitDraftMatcher(parent, ['child/item.yml', 'child/opencollection.yml', 'environments/other.yml']);
    assert.ok(selection(gitFilePath(child, 'item.yml')));
    assert.ok(selection(gitFilePath(child, 'opencollection.yml')));
    assert.ok(!selection(gitFilePath(child, '00001.yml')));
    assert.ok(!selection(gitFilePath(parent, 'environments/custom-name.yaml')));
    assert.ok(!selection(gitFilePath(parent, 'child-other/item.yml')));
    assert.ok(!selection(undefined));
  }
  assert.notEqual(gitFilePath('/collections/', 'one\\two.yml'), gitFilePath('/collections', 'one/two.yml'));
});
