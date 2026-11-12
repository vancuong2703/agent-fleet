import { useEffect, useRef, useState } from 'react';
import type { ModelPrice, ModelPrices } from '../../../shared/eval.js';

/** Empty means "unknown", which must stay null rather than become a free zero. */
export function parsePriceField(text: string): number | null {
  const trimmed = text.trim();
  if (trimmed === '') return null;
  const value = Number(trimmed);
  if (!Number.isFinite(value) || value < 0) throw new Error('Giá phải ≥ 0');
  return value;
}

const today = (): string => new Date().toISOString().slice(0, 10);

/** Patch one model price while keeping aliases, equivalentOf and source intact. */
export function upsertModelPrice(
  prices: ModelPrices,
  key: string,
  patch: Pick<ModelPrice, 'input' | 'cachedInput' | 'output' | 'billing' | 'note'>,
): ModelPrices {
  const existing = prices.models[key] ?? { input: null, cachedInput: null, output: null };
  return {
    ...prices,
    models: { ...prices.models, [key]: { ...existing, ...patch, updatedAt: today() } },
  };
}

type Billing = 'api' | 'free' | 'included';
type RateField = 'input' | 'cachedInput' | 'output';

interface Draft {
  key: string; input: string; cachedInput: string; output: string; billing: Billing; note: string; aliases: string[];
}

const text = (value: number | null | undefined): string => typeof value === 'number' && Number.isFinite(value) ? String(value) : '';

function draftOf(key: string, price: ModelPrice | undefined): Draft {
  return {
    key,
    input: text(price?.input), cachedInput: text(price?.cachedInput), output: text(price?.output),
    billing: price?.billing ?? 'api', note: price?.note ?? '', aliases: price?.aliases ?? [],
  };
}

export interface PriceEditorProps {
  value: ModelPrices;
  onChange: (next: ModelPrices) => void;
  focusKey?: string | null;
  language: string;
  /** Save stays disabled while an inline rate error is visible. */
  onValidityChange?: (valid: boolean) => void;
}

/** Table form for ModelPrices.models: one row per model key, blank rates stay null. */
export function PriceEditor({ value, onChange, focusKey, language, onValidityChange }: PriceEditorProps) {
  const vi = language === 'vi';
  const [drafts, setDrafts] = useState<Draft[]>(() => Object.entries(value.models).map(([key, price]) => draftOf(key, price)));
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [query, setQuery] = useState('');
  const [newKey, setNewKey] = useState('');
  const refs = useRef<Record<string, HTMLInputElement | null>>({});

  useEffect(() => {
    onValidityChange?.(Object.keys(errors).every(key => key === 'new'));
  }, [errors, onValidityChange]);

  useEffect(() => {
    if (!focusKey) return;
    const input = refs.current[focusKey];
    if (!input) return;
    input.scrollIntoView({ block: 'nearest' });
    input.focus({ preventScroll: true });
  }, [focusKey]);

  const commit = (draft: Draft) => {
    const next: Record<string, string> = {};
    const rates: Partial<Record<RateField, number | null>> = {};
    for (const field of ['input', 'cachedInput', 'output'] as const) {
      try {
        rates[field] = parsePriceField(draft[field]);
        delete next[`${draft.key}.${field}`];
      } catch (cause) {
        next[`${draft.key}.${field}`] = cause instanceof Error ? cause.message : String(cause);
      }
    }
    setErrors(current => {
      const merged = { ...current };
      for (const field of ['input', 'cachedInput', 'output'] as const) delete merged[`${draft.key}.${field}`];
      return { ...merged, ...next };
    });
    if (Object.keys(next).length > 0) return;
    onChange(upsertModelPrice(value, draft.key, {
      input: rates.input ?? null, cachedInput: rates.cachedInput ?? null, output: rates.output ?? null,
      billing: draft.billing, note: draft.note.trim() || undefined,
    }));
  };

  const patch = (key: string, change: Partial<Draft>): void => {
    setDrafts(list => list.map(item => item.key === key ? { ...item, ...change } : item));
    const current = drafts.find(item => item.key === key);
    if (current) commit({ ...current, ...change });
  };

  const setRate = (key: string, field: RateField, valueText: string): void => patch(key, { [field]: valueText } as Partial<Draft>);

  const setBilling = (key: string, billing: Billing): void => {
    // Explicit "free" means zero rates; "included" keeps the listed rates but bills 0.
    patch(key, billing === 'free' ? { billing, input: '0', cachedInput: '0', output: '0' } : { billing });
  };

  const add = (): void => {
    const key = newKey.trim();
    if (!key) { setErrors(current => ({ ...current, new: vi ? 'Cần tên model.' : 'Model name is required.' })); return; }
    if (drafts.some(item => item.key === key)) { setErrors(current => ({ ...current, new: vi ? 'Model này đã có.' : 'That model already exists.' })); return; }
    setErrors(current => { const merged = { ...current }; delete merged.new; return merged; });
    setDrafts(list => [...list, draftOf(key, undefined)]);
    onChange(upsertModelPrice(value, key, { input: null, cachedInput: null, output: null }));
    setNewKey('');
  };

  const needle = query.trim().toLocaleLowerCase();
  const visible = needle ? drafts.filter(item => item.key.toLocaleLowerCase().includes(needle)) : drafts;
  const rateLabel = (row: Draft, field: RateField): string => {
    const name = field === 'cachedInput' ? (vi ? 'Cache đọc' : 'Cache read') : field === 'output' ? 'Output' : 'Input';
    return `${row.key} · ${name} USD/1M`;
  };

  return <div className="eval-price-editor">
    <div className="eval-price-toolbar">
      <input type="search" value={query} onChange={event => setQuery(event.target.value)} aria-label={vi ? 'Tìm model' : 'Find model'} placeholder={vi ? 'Tìm model hoặc provider' : 'Find a model or provider'} />
      <div className="eval-price-add">
        <input value={newKey} onChange={event => setNewKey(event.target.value)} onKeyDown={event => { if (event.key === 'Enter') { event.preventDefault(); add(); } }} aria-label={vi ? 'Model mới' : 'New model'} placeholder="provider/model" spellCheck={false} />
        <button type="button" className="btn ghost" onClick={add}>{vi ? 'Thêm model' : 'Add model'}</button>
      </div>
    </div>
    {errors.new && <p className="eval-error" role="alert">{errors.new}</p>}
    <div className="eval-price-head" aria-hidden="true">
      <span>Model</span><span>Input</span><span>{vi ? 'Cache đọc' : 'Cache read'}</span><span>Output</span><span>{vi ? 'Cách tính' : 'Billing'}</span><span>{vi ? 'Ghi chú' : 'Note'}</span>
    </div>
    <div className="eval-price-rows">
      {visible.map(row => <div className={`eval-price-row${focusKey === row.key ? ' is-focus' : ''}`} key={row.key} data-price-key={row.key}>
        <span className="eval-price-name" title={row.key}>
          <b>{row.key}</b>
          {row.aliases.length > 0 ? <small>{vi ? 'bí danh' : 'alias'}: {row.aliases.join(', ')}</small> : null}
        </span>
        {(['input', 'cachedInput', 'output'] as const).map(field => <span className="eval-price-field" key={field}>
          <input
            ref={element => { if (field === 'input') { refs.current[row.key] = element; } }}
            inputMode="decimal" value={row[field]} aria-label={rateLabel(row, field)}
            placeholder={vi ? 'trống = chưa rõ' : 'blank = unknown'}
            onChange={event => setRate(row.key, field, event.target.value)}
          />
          {errors[`${row.key}.${field}`] && <small className="eval-error" role="alert">{errors[`${row.key}.${field}`]}</small>}
        </span>)}
        <select value={row.billing} onChange={event => setBilling(row.key, event.target.value as Billing)} aria-label={`${row.key} · ${vi ? 'Cách tính' : 'Billing'}`}>
          <option value="api">{vi ? 'Tính phí API' : 'API rates'}</option>
          <option value="free">{vi ? 'Miễn phí' : 'Free'}</option>
          <option value="included">{vi ? 'Gói trọn' : 'Included'}</option>
        </select>
        <input value={row.note} onChange={event => patch(row.key, { note: event.target.value })} aria-label={`${row.key} · ${vi ? 'Ghi chú' : 'Note'}`} placeholder={vi ? 'Nguồn, điều kiện giá...' : 'Source, pricing conditions...'} />
      </div>)}
    </div>
    {visible.length === 0 && <p className="tablenote">{vi ? 'Không có model nào khớp tìm kiếm.' : 'No model matches this search.'}</p>}
    <p className="tablenote">{vi
      ? 'USD trên 1 triệu token. Ô trống nghĩa là chưa rõ giá, không phải 0. “Miễn phí” đặt giá 0; “Gói trọn” tính 0 nhưng giữ giá niêm yết.'
      : 'USD per million tokens. A blank field means an unknown price, not zero. “Free” sets rates to 0; “Included” bills 0 but keeps the listed rates.'}</p>
  </div>;
}
