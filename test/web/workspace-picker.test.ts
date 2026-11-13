import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, test } from 'vitest';

import type { Plan } from '../../shared/types.js';
import { WorkspacePicker, buildWorkspaceOptions, filterWorkspaceOptions } from '../../web/src/ui/WorkspacePicker.js';

function plan(id: string, name: string, repoPath: string): Plan {
  return { id, name, slug: id, repoPath, baseBranch: 'main', createdAt: 0 };
}

const labels = { workspace: 'Tool workspace', workspaceHint: 'Tool home' };
const plans: Plan[] = [
  plan('p-zeta', 'Zeta mobile', 'C:\\repos\\zeta'),
  plan('p-beta', 'Kế hoạch beta', 'C:\\repos\\beta'),
  plan('p-alpha', 'Alpha dashboard', 'C:\\repos\\shared mono'),
  plan('p-gamma', 'Gamma API', 'D:\\work space\\gamma'),
  plan('p-alpha2', 'Alpha backend', 'C:\\repos\\shared mono'),
  plan('p-ten', 'Plan 10', 'C:\\repos\\ten'),
  plan('p-two', 'Plan 2', 'C:\\repos\\two'),
];

describe('buildWorkspaceOptions', () => {
  test('tool workspace first, plans sorted by name with numeric awareness', () => {
    const options = buildWorkspaceOptions(plans, labels);
    expect(options[0]).toMatchObject({ value: 'workspace', kind: 'workspace', name: 'Tool workspace' });
    expect(options.slice(1).map(option => option.name)).toEqual([
      'Alpha backend', 'Alpha dashboard', 'Gamma API', 'Kế hoạch beta', 'Plan 2', 'Plan 10', 'Zeta mobile',
    ]);
  });

  test('plans sharing a repo stay separate so launch keeps each planId', () => {
    const shared = buildWorkspaceOptions(plans, labels).filter(option => option.path === 'C:\\repos\\shared mono');
    expect(shared.map(option => option.value)).toEqual(['plan:p-alpha2', 'plan:p-alpha']);
  });

  test('does not mutate the input array', () => {
    const input = [...plans];
    buildWorkspaceOptions(input, labels);
    expect(input).toEqual(plans);
  });
});

describe('filterWorkspaceOptions', () => {
  const options = buildWorkspaceOptions(plans, labels);

  test('empty or whitespace query keeps everything', () => {
    expect(filterWorkspaceOptions(options, '')).toEqual(options);
    expect(filterWorkspaceOptions(options, '   ')).toEqual(options);
  });

  test('matches plan name case-insensitively', () => {
    expect(filterWorkspaceOptions(options, 'gAmMa').map(option => option.value)).toEqual(['plan:p-gamma']);
  });

  test('matches repo path, including paths with spaces', () => {
    expect(filterWorkspaceOptions(options, 'work space').map(option => option.value)).toEqual(['plan:p-gamma']);
    expect(filterWorkspaceOptions(options, 'c:\\repos\\zeta').map(option => option.value)).toEqual(['plan:p-zeta']);
  });

  test('ignores Vietnamese diacritics', () => {
    expect(filterWorkspaceOptions(options, 'ke hoach').map(option => option.value)).toEqual(['plan:p-beta']);
    expect(filterWorkspaceOptions(options, 'Kế hoạch').map(option => option.value)).toEqual(['plan:p-beta']);
  });

  test('a shared repo query returns both plans', () => {
    expect(filterWorkspaceOptions(options, 'shared mono').map(option => option.value)).toEqual(['plan:p-alpha2', 'plan:p-alpha']);
  });

  test('tool workspace matches its label and the workspace keyword', () => {
    expect(filterWorkspaceOptions(options, 'tool workspace').map(option => option.value)).toEqual(['workspace']);
    expect(filterWorkspaceOptions(options, 'workspace').map(option => option.value)).toEqual(['workspace']);
  });

  test('no match returns an empty list', () => {
    expect(filterWorkspaceOptions(options, 'zzz-khong-co')).toEqual([]);
  });
});

describe('WorkspacePicker markup', () => {
  test('renders a combobox trigger with the selected plan, never a native select', () => {
    const html = renderToStaticMarkup(createElement(WorkspacePicker, { value: 'plan:p-beta', onChange: () => {}, plans }));
    expect(html).toContain('role="combobox"');
    expect(html).toContain('aria-haspopup="listbox"');
    expect(html).toContain('aria-expanded="false"');
    expect(html).toContain('Kế hoạch beta');
    expect(html).toContain('C:\\repos\\beta');
    expect(html).not.toContain('<select');
  });

  test('shows the tool workspace label by default (VI context)', () => {
    const html = renderToStaticMarkup(createElement(WorkspacePicker, { value: 'workspace', onChange: () => {}, plans }));
    expect(html).toContain('Không gian riêng của công cụ');
  });

  test('falls back gracefully when the selected plan disappeared', () => {
    const html = renderToStaticMarkup(createElement(WorkspacePicker, { value: 'plan:gone', onChange: () => {}, plans: [] }));
    expect(html).toContain('Plan không còn tồn tại');
  });
});
