import { useEffect, useId, useState } from 'react';
import type { AgentId } from '../../../shared/types.js';
import type { ReasoningOptions } from '../../../shared/reasoning.js';
import { useLanguage } from '../ui/language.js';

export function ThinkingPicker({ agent, model, value, onChange }: {
  agent: AgentId; model: string | null; value: string | null; onChange: (value: string | null) => void;
}) {
  const { t } = useLanguage();
  const id = useId();
  const selectId = useId();
  const key = `${agent}/${model ?? ''}`;
  const [entry, setEntry] = useState<{ key: string; options: ReasoningOptions } | null>(null);
  useEffect(() => {
    const controller = new AbortController();
    void fetch(`/api/agents/${agent}/reasoning${model ? `?model=${encodeURIComponent(model)}` : ''}`, { credentials: 'same-origin', signal: controller.signal })
      .then(async response => {
        if (!response.ok) throw new Error('Thinking metadata unavailable');
        const options = await response.json() as ReasoningOptions;
        if (!controller.signal.aborted) setEntry({ key, options });
      }).catch(() => { if (!controller.signal.aborted) setEntry({ key, options: { levels: [], current: null, source: t('Thinking metadata unavailable; use CLI default.', 'Chưa đọc được mức thinking; dùng mặc định CLI.') } }); });
    return () => controller.abort();
  }, [key, agent, model]);
  const options = entry?.key === key ? entry.options : null;
  const levels = options?.levels ?? [];
  return (
    <div className="field-card thinking-picker">
      <div className="field-card-head">
        <label htmlFor={selectId} className="field-card-label">{t('Thinking level', 'Mức thinking')}</label>
        {options?.current && <span className="field-card-meta">{options.current}</span>}
      </div>
      <select
        id={selectId}
        aria-label={t('Thinking level', 'Mức thinking')}
        aria-describedby={id}
        value={value ?? ''}
        onChange={event => onChange(event.target.value || null)}
        disabled={!options}
      >
        <option value="">{t('CLI default', 'Mặc định CLI')}{options?.current ? ` (${options.current})` : ''}</option>
        {value && !levels.includes(value) && <option value={value}>{value} · {t('unverified', 'chưa xác minh')}</option>}
        {levels.map(level => <option key={level} value={level}>{level}</option>)}
      </select>
      <small id={id} className="small-note">{options ? levels.length ? t('Applies to this run only. Higher thinking can take longer and use more tokens.', 'Chỉ áp dụng lượt chạy này. Thinking cao có thể chậm hơn và dùng nhiều token hơn.') : options.source : t('Reading supported thinking levels…', 'Đang đọc các mức thinking hỗ trợ…')}</small>
    </div>
  );
}
