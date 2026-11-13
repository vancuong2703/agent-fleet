import { useEffect, useId, useRef, useState, type KeyboardEvent } from 'react';
import type { Plan } from '../../../shared/types.js';
import { Icon } from '../components/Icon.js';
import { useLanguage } from './language.js';
import '../styles/workspace-picker.css';

export interface WorkspaceOption {
  value: string;
  kind: 'workspace' | 'plan';
  name: string;
  path: string | null;
}

export interface WorkspaceLabels { workspace: string; workspaceHint: string }

/** Plans stay separate even when they share a repo: launch must keep the planId. */
export function buildWorkspaceOptions(plans: Plan[], labels: WorkspaceLabels): WorkspaceOption[] {
  const sorted = [...plans].sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: 'base', numeric: true }));
  return [
    { value: 'workspace', kind: 'workspace', name: labels.workspace, path: labels.workspaceHint },
    ...sorted.map(plan => ({ value: `plan:${plan.id}`, kind: 'plan' as const, name: plan.name, path: plan.repoPath })),
  ];
}

function normalize(value: string): string {
  return value.toLowerCase().normalize('NFD').replace(/[\u0300-\u036f]/g, '').replace(/đ/g, 'd').replace(/\s+/g, ' ').trim();
}

export function filterWorkspaceOptions(options: WorkspaceOption[], query: string): WorkspaceOption[] {
  const wanted = normalize(query);
  if (!wanted) return options;
  return options.filter(option => normalize(`${option.name} ${option.path ?? ''}${option.kind === 'workspace' ? ' workspace' : ''}`).includes(wanted));
}

export function WorkspacePicker({ value, onChange, plans }: { value: string; onChange: (value: string) => void; plans: Plan[] }) {
  const { t } = useLanguage();
  const uid = useId();
  const listId = `${uid}-list`;
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);

  const options = buildWorkspaceOptions(plans, {
    workspace: t('Tool workspace', 'Không gian riêng của công cụ'),
    workspaceHint: t('The tool’s own home directory', 'Thư mục riêng của công cụ'),
  });
  const filtered = filterWorkspaceOptions(options, query);
  const indexOf = new Map(filtered.map((option, index) => [option.value, index]));
  const workspaceGroup = filtered.filter(option => option.kind === 'workspace');
  const planGroup = filtered.filter(option => option.kind === 'plan');
  const selected = options.find(option => option.value === value) ?? null;
  const activeOption = filtered[active] ?? null;
  const activeId = open && activeOption ? `${uid}-opt-${active}` : undefined;

  const openPicker = () => {
    setQuery('');
    const index = options.findIndex(option => option.value === value);
    setActive(index >= 0 ? index : 0);
    setOpen(true);
  };
  const closePicker = (refocus: boolean) => {
    setOpen(false);
    setQuery('');
    if (refocus) triggerRef.current?.focus();
  };
  const choose = (option: WorkspaceOption) => {
    onChange(option.value);
    closePicker(true);
  };

  useEffect(() => {
    if (open) inputRef.current?.focus();
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent) => {
      if (rootRef.current && !rootRef.current.contains(event.target as Node)) closePicker(false);
    };
    document.addEventListener('pointerdown', onPointerDown);
    return () => document.removeEventListener('pointerdown', onPointerDown);
  }, [open]);

  useEffect(() => {
    if (active > filtered.length - 1) setActive(Math.max(0, filtered.length - 1));
  }, [filtered.length, active]);

  useEffect(() => {
    if (open && activeId) document.getElementById(activeId)?.scrollIntoView({ block: 'nearest' });
  }, [open, activeId]);

  const onTriggerKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') { event.preventDefault(); openPicker(); }
  };
  const onRootKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (!open) return;
    if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); closePicker(true); }
    else if (event.key === 'Tab') closePicker(false);
  };
  const onInputKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      if (!filtered.length) return;
      setActive(current => event.key === 'ArrowDown' ? Math.min(current + 1, filtered.length - 1) : Math.max(current - 1, 0));
    } else if (event.key === 'Home' && filtered.length) { event.preventDefault(); setActive(0); }
    else if (event.key === 'End' && filtered.length) { event.preventDefault(); setActive(filtered.length - 1); }
    else if (event.key === 'Enter' && activeOption) { event.preventDefault(); choose(activeOption); }
  };

  const renderOption = (option: WorkspaceOption) => {
    const index = indexOf.get(option.value) ?? 0;
    const isSelected = option.value === value;
    return <li
      key={option.value}
      id={`${uid}-opt-${index}`}
      role="option"
      aria-selected={isSelected}
      className={`wp-option${isSelected ? ' is-selected' : ''}${index === active ? ' is-active' : ''}`}
      onMouseEnter={() => setActive(index)}
      onClick={() => choose(option)}
    >
      <span className="wp-option-icon"><Icon name={option.kind === 'plan' ? 'folder' : 'terminal'} size={14} /></span>
      <span className="wp-option-text">
        <span className="wp-option-name" title={option.name}>{option.name}</span>
        {option.path && <span className="wp-option-path" title={option.path}>{option.path}</span>}
      </span>
      {isSelected && <span className="wp-check" data-testid="wp-check"><Icon name="status-done" size={14} /></span>}
    </li>;
  };

  const triggerName = selected ? selected.name : t('Plan no longer exists', 'Plan không còn tồn tại');
  const triggerPath = selected ? selected.path : value;

  return <div className="workspace-picker" ref={rootRef} data-open={open || undefined} onKeyDown={onRootKeyDown}>
    <button
      type="button"
      ref={triggerRef}
      className="wp-trigger"
      role="combobox"
      aria-haspopup="listbox"
      aria-expanded={open}
      aria-controls={listId}
      aria-label={t('CLI location', 'Vị trí mở CLI')}
      onClick={() => (open ? closePicker(true) : openPicker())}
      onKeyDown={onTriggerKeyDown}
    >
      <span className="wp-trigger-icon"><Icon name={value === 'workspace' ? 'terminal' : 'folder'} size={15} /></span>
      <span className="wp-trigger-text">
        <span className="wp-trigger-name" title={triggerName}>{triggerName}</span>
        {triggerPath && <span className="wp-trigger-path" title={triggerPath}>{triggerPath}</span>}
      </span>
      <span className="wp-chevron"><Icon name="chevron-down" size={14} /></span>
    </button>
    {open && <div className="wp-pop">
      <div className="wp-search">
        <Icon name="search" size={14} />
        <input
          ref={inputRef}
          type="text"
          role="searchbox"
          aria-label={t('Search by plan name or repo path', 'Tìm theo tên plan hoặc đường dẫn repo')}
          aria-controls={listId}
          aria-expanded="true"
          aria-autocomplete="list"
          aria-activedescendant={activeId}
          autoComplete="off"
          spellCheck={false}
          placeholder={t('Search plans or paths…', 'Tìm plan hoặc đường dẫn…')}
          value={query}
          onChange={event => { setQuery(event.target.value); setActive(0); }}
          onKeyDown={onInputKeyDown}
        />
        {query && <button type="button" className="wp-clear" aria-label={t('Clear search', 'Xoá tìm kiếm')} onClick={() => { setQuery(''); setActive(0); inputRef.current?.focus(); }}><Icon name="close" size={12} /></button>}
      </div>
      <ul className="wp-list" role="listbox" id={listId} aria-label={t('CLI location', 'Vị trí mở CLI')}>
        {workspaceGroup.length > 0 && <li role="presentation" className="wp-group">{t('Default', 'Mặc định')}</li>}
        {workspaceGroup.map(renderOption)}
        {planGroup.length > 0 && <li role="presentation" className="wp-group">{t('Plans', 'Kế hoạch')} · {planGroup.length}</li>}
        {planGroup.map(renderOption)}
        {!filtered.length && <li role="presentation" className="wp-empty">
          <span className="wp-empty-title">{t(`No matches for “${query}”`, `Không tìm thấy kết quả cho “${query}”`)}</span>
          <span className="wp-empty-hint">{t('Try a plan name or a repo path.', 'Thử tên plan hoặc đường dẫn repo.')}</span>
        </li>}
      </ul>
      <div className="wp-footer" aria-hidden="true">
        <span><kbd>↑</kbd><kbd>↓</kbd>{t('navigate', 'di chuyển')}</span>
        <span><kbd>Enter</kbd>{t('select', 'chọn')}</span>
        <span><kbd>Esc</kbd>{t('close', 'đóng')}</span>
      </div>
    </div>}
  </div>;
}
