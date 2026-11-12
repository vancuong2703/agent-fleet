import { useEffect, useMemo, useRef, useState, type FormEvent, type ReactNode } from 'react';
import type { AgentId } from '../../../shared/types.js';
import type { BenchInput, BenchScore, EvalDetail, EvalFilters, EvalResponse, EvalRow, ModelPrices } from '../../../shared/eval.js';
import { api } from '../api.js';
import { Icon } from '../components/Icon.js';
import { Logo, Notice, PageHead } from './Common.js';
import { DASH, formatTps, speedConfidence } from './eval-format.js';
import { useLanguage } from './language.js';
import { PriceEditor, upsertModelPrice } from './PriceEditor.js';

export { DASH, formatTps, speedConfidence };
const DAY = 86_400_000;

const finite = (value: number | null | undefined): value is number => typeof value === 'number' && Number.isFinite(value);

/** Unknown → dash; zero is a real value. */
export function num(value: number | null | undefined, digits = 0): string {
  return finite(value) ? value.toFixed(digits) : DASH;
}
export function pct(value: number | null | undefined): string {
  return finite(value) ? `${Math.round(value * 1000) / 10}%` : DASH;
}
export function tok(value: number | null | undefined): string {
  if (!finite(value)) return DASH;
  if (value >= 1e9) return `${+(value / 1e9).toFixed(2)}B`;
  if (value >= 1e6) return `${+(value / 1e6).toFixed(2)}M`;
  if (value >= 1e3) return `${+(value / 1e3).toFixed(1)}k`;
  return String(Math.round(value));
}
export function usd(value: number | null | undefined): string {
  if (!finite(value)) return DASH;
  if (value === 0) return '$0.00';
  if (value < 0.01) return `$${value.toFixed(4)}`;
  return `$${value.toFixed(2)}`;
}
export function tps(value: number | null | undefined): string {
  return formatTps(value);
}
export function score(value: number | null | undefined): string {
  return finite(value) ? value.toFixed(1) : DASH;
}

export type EvalSortKey = 'rank' | 'model' | 'score' | 'defects' | 'success' | 'speed' | 'tokens' | 'cost' | 'equiv';
export interface EvalSort { key: EvalSortKey; dir: 'asc' | 'desc' }
export const DEFAULT_SORT: Record<EvalSortKey, 'asc' | 'desc'> = {
  rank: 'asc', model: 'asc', score: 'desc', defects: 'asc', success: 'desc', speed: 'desc', tokens: 'desc', cost: 'asc', equiv: 'desc',
};

function sortValue(row: EvalRow, key: EvalSortKey): number | string | null {
  switch (key) {
    case 'rank': return row.rank;
    case 'model': return row.model.toLocaleLowerCase();
    case 'score': return row.review.avgScore;
    case 'defects': return row.review.count > 0 ? row.review.defects : null;
    case 'success': return row.successRate;
    case 'speed': return row.speed.outTps;
    case 'tokens': return row.tokens.total;
    case 'cost': return row.cost.usd;
    case 'equiv': return row.cost.equivalentUsd;
  }
}

/** Sort by a column; unknown values always sink to the bottom, ties stay stable by identity. */
export function sortEvalRows(rows: readonly EvalRow[], sort: EvalSort): EvalRow[] {
  const direction = sort.dir === 'asc' ? 1 : -1;
  return rows.slice().sort((a, b) => {
    const left = sortValue(a, sort.key); const right = sortValue(b, sort.key);
    const leftKnown = left !== null && left !== undefined; const rightKnown = right !== null && right !== undefined;
    if (!leftKnown && !rightKnown) return a.id.localeCompare(b.id);
    if (!leftKnown) return 1;
    if (!rightKnown) return -1;
    if (typeof left === 'string' || typeof right === 'string') return String(left).localeCompare(String(right)) * direction;
    return (left - right) * direction || a.id.localeCompare(b.id);
  });
}

/** Local data older than 90 days is shown but flagged; unknown measuredAt is not "fresh". */
export function benchAgeDays(measuredAt: number | null | undefined, now = Date.now()): number | null {
  return finite(measuredAt) ? Math.floor((now - measuredAt) / DAY) : null;
}
export function isBenchStale(measuredAt: number | null | undefined, now = Date.now(), maxDays = 90): boolean {
  const age = benchAgeDays(measuredAt, now);
  return age === null || age > maxDays;
}

function useEval(filters: EvalFilters) {
  const [data, setData] = useState<EvalResponse | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const key = `${filters.days ?? ''}|${filters.category ?? ''}|${filters.all ?? ''}|${attempt}`;
  useEffect(() => {
    let cancelled = false; setLoaded(false);
    void api.eval(filters).then(
      result => { if (!cancelled) { setData(result); setError(null); setLoaded(true); } },
      cause => { if (!cancelled) { setError(cause instanceof Error ? cause.message : String(cause)); setLoaded(true); } },
    );
    return () => { cancelled = true; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);
  return { data, loaded, error, retry: () => setAttempt(value => value + 1) };
}

type DetailState = { status: 'idle' } | { status: 'loading'; row: EvalRow } | { status: 'ready'; row: EvalRow; detail: EvalDetail } | { status: 'error'; row: EvalRow; message: string };

function useEvalDetail(target: EvalRow | null, filters: { days: number; category?: string }, nonce: number) {
  const [state, setState] = useState<DetailState>({ status: 'idle' });
  useEffect(() => {
    if (!target) { setState({ status: 'idle' }); return; }
    let cancelled = false; setState({ status: 'loading', row: target });
    void api.evalModel({ agent: target.agent ?? undefined, provider: target.provider ?? undefined, model: target.model, days: filters.days, category: filters.category })
      .then(
        detail => { if (!cancelled) setState({ status: 'ready', row: target, detail }); },
        cause => { if (!cancelled) setState({ status: 'error', row: target, message: cause instanceof Error ? cause.message : String(cause) }); },
      );
    return () => { cancelled = true; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [target?.id, filters.days, filters.category, nonce]);
  return state;
}

function Overlay({ label, onClose, children, className = '' }: { label: string; onClose: () => void; children: ReactNode; className?: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const closeRef = useRef(onClose); closeRef.current = onClose;
  useEffect(() => {
    const previous = document.activeElement as HTMLElement | null; ref.current?.focus();
    const key = (event: KeyboardEvent) => {
      if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); closeRef.current(); }
      if (event.key !== 'Tab' || !ref.current) return;
      const controls = [...ref.current.querySelectorAll<HTMLElement>('button:not(:disabled),input:not(:disabled),select:not(:disabled),textarea:not(:disabled),a[href],[tabindex="0"]')].filter(el => el.getClientRects().length);
      const first = controls[0]; const last = controls.at(-1);
      if (!first) { event.preventDefault(); return; }
      if (event.shiftKey && (document.activeElement === first || document.activeElement === ref.current)) { event.preventDefault(); last?.focus(); }
      else if (!event.shiftKey && (document.activeElement === last || document.activeElement === ref.current)) { event.preventDefault(); first.focus(); }
    };
    document.addEventListener('keydown', key, true);
    return () => { document.removeEventListener('keydown', key, true); previous?.focus?.(); };
  }, []);
  return <div className="eval-scrim" onClick={onClose}>
    <div ref={ref} tabIndex={-1} role="dialog" aria-modal="true" aria-label={label} className={`eval-modal ${className}`} onClick={event => event.stopPropagation()}>{children}</div>
  </div>;
}

function AgentCell({ row, language }: { row: EvalRow; language: string }) {
  const names: Record<string, string> = { codex: 'Codex', qodercli: 'Qoder', agy: 'Antigravity', opencode: 'OpenCode', fake: 'Test agent', dsh: 'DSH' };
  return <span className="eval-model">
    {row.agent ? <Logo agent={row.agent as AgentId} small /> : <span className="eval-agent badge plain">{language === 'vi' ? 'Chỉ bench' : 'Bench only'}</span>}
    <span className="eval-model-text"><b title={row.model}>{row.model}</b><small>{[row.agent ? names[row.agent] ?? row.agent : null, row.provider, row.identityVerified ? null : (language === 'vi' ? 'chưa xác minh' : 'unverified')].filter(Boolean).join(' · ')}</small></span>
  </span>;
}

const COLUMNS: Array<{ key: EvalSortKey; en: string; vi: string; numeric?: boolean }> = [
  { key: 'rank', en: '#', vi: '#', numeric: true },
  { key: 'model', en: 'Agent / model', vi: 'Agent / model' },
  { key: 'score', en: 'Score', vi: 'Điểm', numeric: true },
  { key: 'defects', en: 'Defects', vi: 'Lỗi', numeric: true },
  { key: 'success', en: 'Success', vi: 'Thành công', numeric: true },
  { key: 'speed', en: 'tok/s', vi: 'tok/s', numeric: true },
  { key: 'tokens', en: 'Tokens', vi: 'Token', numeric: true },
  { key: 'cost', en: 'Cost', vi: 'Chi phí', numeric: true },
  { key: 'equiv', en: 'API equivalent', vi: 'Tương đương API', numeric: true },
];

function SpeedCell({ row, language }: { row: EvalRow; language: string }) {
  const vi = language === 'vi';
  const known = finite(row.speed.outTps);
  const low = known && speedConfidence(row.speed.samples) === 'low';
  const effective = vi
    ? 'Tốc độ hiệu dụng: gồm thời gian chạy tool, chờ mạng và thử lại.'
    : 'Effective speed: includes tool time, network wait and retries.';
  const reason = finite(row.avgDurationMs) && row.avgDurationMs < 5_000
    ? 'job < 5 s'
    : !finite(row.tokens.output)
      ? (vi ? 'không có output token' : 'no output tokens')
      : (vi ? 'không có thời gian chạy/output token' : 'no run duration/output tokens');
  const title = known
    ? `${formatTps(row.speed.outTps)} tok/s · ${effective}${low ? ` ${vi ? `Chỉ ${row.speed.samples} lần chạy đo được — chưa đáng tin.` : `Only ${row.speed.samples} measured run${row.speed.samples === 1 ? '' : 's'} — not reliable yet.`}` : ''}`
    : `${DASH} · ${reason}. ${effective}`;
  return <td className={`num eval-speed-cell${low ? ' is-low' : ''}`} title={title} data-label={vi ? 'tok/s' : 'tok/s'}>
    <span className="eval-tps-value">{formatTps(row.speed.outTps)}{known ? <small> tok/s</small> : null}</span>
    {known ? <small className="eval-tps-samples">n={row.speed.samples}</small> : null}
  </td>;
}

function RankRows({ rows, sort, onSort, onSelect, language, onSelectTask, onEditPrice, compact }: {
  rows: EvalRow[]; sort: EvalSort; onSort: (key: EvalSortKey) => void; onSelect: (row: EvalRow) => void;
  language: string; onSelectTask?: (taskId: string) => void; onEditPrice?: (key: string) => void; compact?: boolean;
}) {
  return <div className="eval-table-wrap">
    <table className={`table eval-table${compact ? ' compact' : ''}`} aria-label={language === 'vi' ? 'Bảng xếp hạng model' : 'Model ranking'}>
      <thead><tr>{COLUMNS.map((column, index) => <th key={`${column.key}-${index}`} aria-sort={sort.key === column.key ? sort.dir === 'asc' ? 'ascending' : 'descending' : 'none'} className={column.numeric ? 'num' : undefined}>
        <button type="button" className="eval-sort" onClick={() => onSort(column.key)}>{column.en === column.vi ? column.en : (language === 'vi' ? column.vi : column.en)}{sort.key === column.key ? (sort.dir === 'asc' ? ' ↑' : ' ↓') : ''}</button>
      </th>)}</tr></thead>
      <tbody>
        {rows.map(row => <tr key={row.id} className="eval-row" tabIndex={0} onClick={() => onSelect(row)} onKeyDown={event => { if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); onSelect(row); } }}>
          <td className="num" data-label={language === 'vi' ? '#' : '#'}>{row.rank === null ? <span className="badge warn" title={row.warnings.join(' · ') || (language === 'vi' ? 'Chưa đủ mẫu để xếp hạng chính thức' : 'Not enough samples for an official rank')}>{language === 'vi' ? 'tạm thời' : 'provisional'}</span> : <b>{row.rank}</b>}</td>
          <td data-label={language === 'vi' ? 'Agent / model' : 'Agent / model'}><AgentCell row={row} language={language} /></td>
          <td className="num" data-label={language === 'vi' ? 'Điểm' : 'Score'}><span className="eval-score" title={`${row.review.scored} ${language === 'vi' ? 'lượt chấm' : 'scored reviews'}`}>{score(row.review.avgScore)}{row.review.count > 0 ? ` · ${row.review.count}` : ''}</span></td>
          <td className="num" data-label={language === 'vi' ? 'Lỗi' : 'Defects'}>{row.review.count > 0 ? row.review.defects : DASH}</td>
          <td className="num" data-label={language === 'vi' ? 'Thành công' : 'Success'}>{pct(row.successRate)}</td>
          <SpeedCell row={row} language={language} />
          <td className="num" data-label={language === 'vi' ? 'Token' : 'Tokens'}>{tok(row.tokens.total)}</td>
          <td className="num" data-label={language === 'vi' ? 'Chi phí' : 'Cost'}>{usd(row.cost.usd)}{row.cost.basis === 'none'
            ? onEditPrice ? <button type="button" className="eval-link eval-price-action" onClick={event => { event.stopPropagation(); onEditPrice(row.priceKey ?? row.model); }}>{language === 'vi' ? 'Đặt giá' : 'Set price'}</button> : null
            : <small> · {row.cost.basis}</small>}</td>
          <td className="num" data-label={language === 'vi' ? 'Tương đương API' : 'API equivalent'}>{usd(row.cost.equivalentUsd)}</td>
        </tr>)}
      </tbody>
    </table>
    {rows.length === 0 && <p className="eval-empty-row">{language === 'vi' ? 'Không có model nào khớp bộ lọc.' : 'No model matches these filters.'}</p>}
  </div>;
}

function BenchPanel({ rows, all, onToggleAll, onAdd, language, onSelectTask, onOpenPrices }: {
  rows: EvalRow[]; all: boolean; onToggleAll: () => void; onAdd: () => void; language: string;
  onSelectTask?: (taskId: string) => void; onOpenPrices: () => void;
}) {
  const now = Date.now();
  return <section className="panel eval-panel eval-bench" aria-label={language === 'vi' ? 'Điểm bench' : 'Benchmarks'}>
    <h4>{language === 'vi' ? 'Điểm bench' : 'Benchmarks'}
      <span className="spacer" />
      <button type="button" className="chip" aria-pressed={all} onClick={onToggleAll}>{language === 'vi' ? 'Hiện cả model chưa dùng' : 'Show unused models'}</button>
      <button type="button" className="btn ghost" onClick={onAdd}>{language === 'vi' ? 'Thêm điểm' : 'Add score'}</button>
      <button type="button" className="btn ghost" onClick={onOpenPrices}>{language === 'vi' ? 'Sửa giá' : 'Edit prices'}</button>
    </h4>
    <div className="eval-bench-list">
      {rows.length === 0 && <p className="tablenote">{language === 'vi' ? 'Chưa có model nào có điểm bench.' : 'No model has a bench score yet.'}</p>}
      {rows.map(row => <div className="eval-bench-group" key={row.id}>
        <div className="eval-bench-head"><b title={row.model}>{row.model}</b>{row.runs === 0 ? <span className="badge plain">{language === 'vi' ? 'chưa dùng' : 'unused'}</span> : null}</div>
        {row.bench.length === 0 && <p className="eval-muted">{language === 'vi' ? 'Chưa có điểm.' : 'No score yet.'}</p>}
        {row.bench.map(bench => <BenchLine key={bench.id} bench={bench} now={now} onSelectTask={onSelectTask} />)}
      </div>)}
    </div>
  </section>;
}

function BenchLine({ bench, now, onSelectTask }: { bench: BenchScore; now: number; onSelectTask?: (taskId: string) => void }) {
  const stale = isBenchStale(bench.measuredAt, now);
  const age = benchAgeDays(bench.measuredAt, now);
  return <div className={`eval-bench-line${stale ? ' stale' : ''}`}>
    <span className="eval-bench-name">{bench.benchmark}</span>
    <b className="eval-bench-score">{num(bench.score, 1)}{bench.scale ? <small> {bench.scale}</small> : null}</b>
    <span className={`badge ${bench.source === 'web' ? 'plain' : 'ok'}`}>{bench.source}</span>
    <span className="eval-muted" title={bench.measuredAt ? new Date(bench.measuredAt).toLocaleString() : undefined}>
      {bench.measuredAt ? new Date(bench.measuredAt).toLocaleDateString() : DASH}
      {stale ? <em> · {age === null ? '?' : age}d</em> : null}
    </span>
    <span className="eval-muted">{bench.evaluator ?? DASH}</span>
    {bench.taskId && onSelectTask ? <button type="button" className="eval-link" onClick={() => onSelectTask(bench.taskId!)}>{bench.taskId}</button> : bench.taskId ? <span className="eval-muted">{bench.taskId}</span> : null}
    {bench.url ? <a className="eval-link" href={bench.url} target="_blank" rel="noreferrer">{bench.url.replace(/^https?:\/\//, '').slice(0, 28)}</a> : null}
  </div>;
}

function SpeedPanel({ rows, language }: { rows: EvalRow[]; language: string }) {
  const measured = rows.filter(row => finite(row.speed.outTps)).sort((a, b) => b.speed.outTps! - a.speed.outTps!);
  const max = measured.length ? measured[0]!.speed.outTps! : 0;
  return <section className="panel eval-panel eval-speed" aria-label={language === 'vi' ? 'Tốc độ' : 'Speed'}>
    <h4>{language === 'vi' ? 'Tốc độ (tok/s)' : 'Speed (tok/s)'}</h4>
    {measured.length === 0
      ? <p className="tablenote">{language === 'vi' ? 'Chưa có mẫu tối thiểu 5 giây.' : 'No run of at least 5 seconds yet.'}</p>
      : <div className="eval-bars">{measured.map(row => <div className={`eval-bar-row${speedConfidence(row.speed.samples) === 'low' ? ' is-low' : ''}`} key={row.id} title={`${row.model} · n=${row.speed.samples}`}>
        <span className="eval-bar-label">{row.model}</span>
        <span className="eval-bar-track"><i style={{ width: `${max > 0 ? row.speed.outTps! / max * 100 : 0}%` }} /></span>
        <b className="eval-bar-value">{formatTps(row.speed.outTps)}</b>
      </div>)}</div>}
    <p className="tablenote">{language === 'vi'
      ? 'Tốc độ hiệu dụng (token ra/giây), tính cả thời gian chạy tool, chờ mạng và thử lại — không phải tốc độ sinh token thuần. Token vào+ra mỗi run chỉ tính một lần; cache và reasoning không cộng thêm.'
      : 'Effective speed (output tokens/second), including tool time, network wait and retries — not pure generation speed. Input+output count once per run; cache and reasoning are not added again.'}</p>
  </section>;
}

function DetailPanel({ state, language, onSelectTask, onClose, onRetry }: {
  state: DetailState; language: string; onSelectTask?: (taskId: string) => void; onClose: () => void; onRetry: () => void;
}) {
  if (state.status === 'idle') return null;
  const row = state.row;
  return <Overlay label={language === 'vi' ? 'Chi tiết model' : 'Model detail'} onClose={onClose} className="eval-detail-modal">
    <header className="eval-modal-head"><div><span className="eyebrow">{row.agent ?? 'bench'}{row.provider ? ` · ${row.provider}` : ''}</span><h3>{row.model}</h3></div><button type="button" className="btn ghost" onClick={onClose} aria-label={language === 'vi' ? 'Đóng' : 'Close'}><Icon name="close" size={14} /></button></header>
    {state.status === 'loading' && <p role="status">{language === 'vi' ? 'Đang tải chi tiết…' : 'Loading detail…'}</p>}
    {state.status === 'error' && <Notice message={state.message} error onRetry={onRetry} />}
    {state.status === 'ready' && <div className="eval-detail-body">
      <div className="eval-detail-notes">
        <h4>{language === 'vi' ? 'Lượt chấm gần đây' : 'Recent reviews'}</h4>
        {state.detail.reviews.length === 0 && <p className="tablenote">{language === 'vi' ? 'Chưa có lượt chấm. Chạy `fleet review` sau khi review xong.' : 'No review yet. Run `fleet review` after reviewing a job.'}</p>}
        {state.detail.reviews.map(review => <article className="eval-review" key={review.id}>
          <div className="eval-review-top"><b>{score(review.score)}</b><span className={`badge ${review.verdict === 'pass' ? 'ok' : review.verdict === 'fail' ? 'bad' : 'warn'}`}>{review.verdict}</span><span>{language === 'vi' ? 'lỗi' : 'defects'} {review.defects}</span>{review.category ? <span className="badge plain">{review.category}</span> : null}<span className="eval-muted">{review.reviewer} · {new Date(review.createdAt).toLocaleDateString()}</span></div>
          {review.note ? <p>{review.note}</p> : null}
          {review.taskId && onSelectTask ? <button type="button" className="eval-link" onClick={() => { onClose(); onSelectTask(review.taskId); }}>{review.taskId}</button> : <span className="eval-muted">{review.taskId}</span>}
        </article>)}
      </div>
      <div className="eval-detail-daily">
        <h4>{language === 'vi' ? 'Token và chi phí theo ngày' : 'Tokens and cost by day'}</h4>
        {state.detail.daily.length === 0 ? <p className="tablenote">{language === 'vi' ? 'Chưa có dữ liệu theo ngày.' : 'No daily data.'}</p> : <table className="table"><thead><tr><th>{language === 'vi' ? 'Ngày' : 'Day'}</th><th className="num">Token</th><th className="num">{language === 'vi' ? 'Chi phí' : 'Cost'}</th><th className="num">{language === 'vi' ? 'Tương đương API' : 'API equivalent'}</th></tr></thead><tbody>
          {state.detail.daily.map(day => <tr key={day.day}><td className="mono">{day.day}</td><td className="num">{tok(day.tokens.total)}</td><td className="num">{usd(day.costUsd)}</td><td className="num">{usd(day.equivalentUsd)}</td></tr>)}
        </tbody></table>}
        <p className="tablenote">{language === 'vi'
          ? 'Ngày là ngày ghi nhận usage của run, không phải phân bổ billing chính xác qua nửa đêm.'
          : 'The day is the run’s usage attribution day, not precise billing allocation across midnight.'}</p>
      </div>
    </div>}
  </Overlay>;
}

function BenchForm({ rows, onClose, onSaved, language }: { rows: EvalRow[]; onClose: () => void; onSaved: () => void; language: string }) {
  const [model, setModel] = useState(rows[0]?.model ?? '');
  const [benchmark, setBenchmark] = useState('');
  const [value, setValue] = useState('');
  const [scale, setScale] = useState('');
  const [source, setSource] = useState<'local' | 'web'>('local');
  const [url, setUrl] = useState('');
  const [evaluator, setEvaluator] = useState('');
  const [taskId, setTaskId] = useState('');
  const [date, setDate] = useState(new Date().toISOString().slice(0, 10));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const submit = async (event: FormEvent) => {
    event.preventDefault(); setError(null);
    const parsed = Number(value.replace(',', '.'));
    if (!model.trim() || !benchmark.trim()) { setError(language === 'vi' ? 'Cần model và tên benchmark.' : 'Model and benchmark are required.'); return; }
    if (!value.trim() || !Number.isFinite(parsed)) { setError(language === 'vi' ? 'Điểm phải là số.' : 'Score must be a number.'); return; }
    if (source === 'web' && !/^https?:\/\//i.test(url.trim())) { setError(language === 'vi' ? 'Cần URL nguồn http(s).' : 'An http(s) source URL is required.'); return; }
    const measuredAt = Date.parse(date);
    if (!Number.isFinite(measuredAt) || new Date(measuredAt).toISOString().slice(0, 10) !== date) { setError(language === 'vi' ? 'Ngày đo không hợp lệ.' : 'Invalid measurement date.'); return; }
    const body: BenchInput = { model: model.trim(), benchmark: benchmark.trim(), score: parsed, source, scale: scale.trim() || null, url: url.trim() || null, evaluator: evaluator.trim() || null, taskId: taskId.trim() || null, measuredAt };
    setBusy(true);
    try { await api.addBenchScore(body); onSaved(); onClose(); }
    catch (cause) { setError(cause instanceof Error ? cause.message : String(cause)); }
    finally { setBusy(false); }
  };
  return <Overlay label={language === 'vi' ? 'Thêm điểm bench' : 'Add bench score'} onClose={onClose} className="eval-form-modal">
    <header className="eval-modal-head"><h3>{language === 'vi' ? 'Thêm điểm bench' : 'Add bench score'}</h3><button type="button" className="btn ghost" onClick={onClose} aria-label={language === 'vi' ? 'Đóng' : 'Close'}><Icon name="close" size={14} /></button></header>
    <form className="eval-form" onSubmit={submit}>
      <label>{language === 'vi' ? 'Model' : 'Model'}<input list="eval-models" value={model} onChange={event => setModel(event.target.value)} /><datalist id="eval-models">{rows.map(row => <option key={row.id} value={row.model} />)}</datalist></label>
      <label>{language === 'vi' ? 'Benchmark' : 'Benchmark'}<input value={benchmark} onChange={event => setBenchmark(event.target.value)} placeholder="SWE-bench Verified" /></label>
      <div className="eval-form-row">
        <label>{language === 'vi' ? 'Điểm' : 'Score'}<input inputMode="decimal" value={value} onChange={event => setValue(event.target.value)} /></label>
        <label>{language === 'vi' ? 'Thang' : 'Scale'}<input value={scale} onChange={event => setScale(event.target.value)} placeholder="%" /></label>
      </div>
      <div className="eval-form-row">
        <label>{language === 'vi' ? 'Nguồn' : 'Source'}<select value={source} onChange={event => setSource(event.target.value as 'local' | 'web')}><option value="local">local</option><option value="web">web</option></select></label>
        <label>{language === 'vi' ? 'Người chấm' : 'Evaluator'}<input value={evaluator} onChange={event => setEvaluator(event.target.value)} placeholder="leader" /></label>
      </div>
      <label>URL<input type="url" value={url} onChange={event => setUrl(event.target.value)} placeholder="https://…" /></label>
      <label>{language === 'vi' ? 'Ngày đo' : 'Measurement date'}<input type="date" value={date} onChange={event => setDate(event.target.value)} required /></label>
      <label>{language === 'vi' ? 'Task (tuỳ chọn)' : 'Task (optional)'}<input value={taskId} onChange={event => setTaskId(event.target.value)} placeholder="t-…" /></label>
      {error && <p className="eval-error" role="alert">{error}</p>}
      <div className="eval-form-actions"><button type="button" className="btn ghost" onClick={onClose}>{language === 'vi' ? 'Huỷ' : 'Cancel'}</button><button type="submit" className="btn" disabled={busy}>{busy ? '…' : language === 'vi' ? 'Lưu điểm' : 'Save score'}</button></div>
    </form>
  </Overlay>;
}

/** Validate the editable JSON before PUT: full ModelPrices shape, never a partial price map. */
export function validatePrices(value: unknown): ModelPrices {
  if (typeof value !== 'object' || value === null) throw new Error('Expected a JSON object');
  const prices = value as Partial<ModelPrices>;
  if (prices.currency !== 'USD') throw new Error('currency must be "USD"');
  if (typeof prices.models !== 'object' || prices.models === null) throw new Error('models must be an object');
  if (typeof prices.credits !== 'object' || prices.credits === null) throw new Error('credits must be an object');
  const weights = prices.rankWeights;
  if (!weights || typeof weights !== 'object') throw new Error('rankWeights must be an object');
  for (const key of ['review', 'success', 'speed', 'cost'] as const) {
    if (typeof weights[key] !== 'number' || !Number.isFinite(weights[key])) throw new Error(`rankWeights.${key} must be a number`);
  }
  for (const [model, price] of Object.entries(prices.models)) {
    if (typeof price !== 'object' || price === null) throw new Error(`models.${model} must be an object`);
    for (const key of ['input', 'cachedInput', 'output'] as const) {
      if (price[key] !== null && (typeof price[key] !== 'number' || !Number.isFinite(price[key]))) throw new Error(`models.${model}.${key} must be a number or null`);
    }
  }
  return prices as ModelPrices;
}

function PricesDialog({ initialKey, onClose, onSaved, language }: { initialKey?: string | null; onClose: () => void; onSaved: () => void; language: string }) {
  const vi = language === 'vi';
  const [prices, setPrices] = useState<ModelPrices | null>(null);
  const [text, setText] = useState('');
  const [advanced, setAdvanced] = useState(false);
  const [editorKey, setEditorKey] = useState(0);
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [saved, setSaved] = useState(false);
  const [valid, setValid] = useState(true);
  useEffect(() => {
    let cancelled = false;
    void api.modelPrices().then(
      result => {
        if (cancelled) return;
        // A row without a price opens the form on its own key, pre-created so saving is one step.
        const next = initialKey && !Object.hasOwn(result.models, initialKey)
          ? upsertModelPrice(result, initialKey, { input: null, cachedInput: null, output: null })
          : result;
        setPrices(next); setText(JSON.stringify(next, null, 2)); setLoaded(true);
      },
      cause => { if (!cancelled) { setError(cause instanceof Error ? cause.message : String(cause)); setLoaded(true); } },
    );
    return () => { cancelled = true; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const toggleAdvanced = (): void => {
    setError(null); setSaved(false); setValid(true);
    if (!advanced) { setAdvanced(true); return; }
    try {
      const parsed = validatePrices(JSON.parse(text));
      setPrices(parsed); setEditorKey(value => value + 1); setAdvanced(false);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    }
  };
  const save = async (): Promise<void> => {
    setError(null); setSaved(false);
    let body: ModelPrices;
    try {
      body = advanced ? validatePrices(JSON.parse(text)) : validatePrices(prices);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
      return;
    }
    setBusy(true);
    try {
      const result = await api.saveModelPrices(body);
      setPrices(result); setText(JSON.stringify(result, null, 2)); setSaved(true); onSaved();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally { setBusy(false); }
  };
  return <Overlay label={vi ? 'Sửa giá model' : 'Edit model prices'} onClose={onClose} className="eval-prices-modal">
    <header className="eval-modal-head">
      <div><h3>{vi ? 'Giá model' : 'Model prices'}</h3><p className="eval-muted">{vi ? 'USD trên 1 triệu token · mỗi khóa provider/model một dòng' : 'USD per million tokens · one row per provider/model key'}</p></div>
      <div className="eval-prices-head-actions">
        <button type="button" className="eval-link" aria-pressed={advanced} onClick={toggleAdvanced}>{advanced ? (vi ? 'Quay lại form' : 'Back to form') : (vi ? 'Sửa JSON nâng cao' : 'Advanced JSON')}</button>
        <button type="button" className="btn ghost" onClick={onClose} aria-label={vi ? 'Đóng' : 'Close'}><Icon name="close" size={14} /></button>
      </div>
    </header>
    {!loaded && <p role="status">{vi ? 'Đang tải...' : 'Loading...'}</p>}
    {error && !prices && <Notice message={error} error />}
    {prices && (advanced
      ? <textarea className="eval-json" aria-label={vi ? 'JSON giá model' : 'Model prices JSON'} value={text} onChange={event => setText(event.target.value)} spellCheck={false} />
      : <PriceEditor key={editorKey} value={prices} onChange={next => { setPrices(next); setText(JSON.stringify(next, null, 2)); }} focusKey={initialKey ?? null} language={language} onValidityChange={setValid} />)}
    {error && prices && <p className="eval-error" role="alert">{error}</p>}
    {saved && <p className="eval-success" role="status">{vi ? 'Đã lưu giá.' : 'Prices saved.'}</p>}
    <div className="eval-form-actions"><button type="button" className="btn ghost" onClick={onClose}>{vi ? 'Đóng' : 'Close'}</button><button type="button" className="btn" disabled={!prices || busy || (!advanced && !valid)} onClick={save}>{busy ? '...' : vi ? 'Lưu giá' : 'Save prices'}</button></div>
  </Overlay>;
}

export interface EvalPageProps {
  onSelectTask?: (taskId: string) => void;
}

export function EvalPage({ onSelectTask }: EvalPageProps) {
  const { language } = useLanguage();
  const [days, setDays] = useState(30);
  const [category, setCategory] = useState('');
  const [all, setAll] = useState(false);
  const [sort, setSort] = useState<EvalSort>({ key: 'rank', dir: 'asc' });
  const [expanded, setExpanded] = useState(false);
  const [selected, setSelected] = useState<EvalRow | null>(null);
  const [detailNonce, setDetailNonce] = useState(0);
  const [benchForm, setBenchForm] = useState(false);
  const [prices, setPrices] = useState(false);
  const [priceKey, setPriceKey] = useState<string | null>(null);
  const [benchVersion, setBenchVersion] = useState(0);
  const openPrices = (key: string | null = null): void => { setPriceKey(key); setPrices(true); };
  const filters = { days, category: category || undefined, all: all ? 1 : undefined };
  const result = useEval(filters);
  const rows = useMemo(() => sortEvalRows(result.data?.rows ?? [], sort), [result.data, sort]);
  const detail = useEvalDetail(selected, { days, category: category || undefined }, detailNonce);
  const categories = result.data?.categories ?? [];
  const shown = expanded ? rows : rows.slice(0, 8);
  const onSort = (key: EvalSortKey) => setSort(current => current.key === key ? { key, dir: current.dir === 'asc' ? 'desc' : 'asc' } : { key, dir: DEFAULT_SORT[key] });
  const empty = result.loaded && !result.error && rows.length === 0;
  const weights = result.data?.rankWeights;
  const formula = weights ? (language === 'vi'
    ? `Điểm/10 × ${weights.review}; thành công × ${weights.success}; tốc độ/max × ${weights.speed}; (1 − chi phí mỗi 1M token/max) × ${weights.cost}. Thành phần thiếu được chia lại trọng số.`
    : `Score/10 × ${weights.review}; success × ${weights.success}; speed/max × ${weights.speed}; (1 − cost per 1M tokens/max) × ${weights.cost}. Missing components redistribute weights.`) : '';

  return <div className="wrap compare-page eval-page" data-page="compare">
    <PageHead title="EVA" accent="LUATE" label={language === 'vi' ? 'Đánh giá' : 'Evaluate'} eyebrow={language === 'vi' ? 'Xếp hạng theo dữ liệu thật' : 'Ranked on real run data'} actions={<>
      <div className="filters" role="group" aria-label={language === 'vi' ? 'Khoảng thời gian' : 'Time window'}>{[7, 30, 90].map(value => <button type="button" className="chip" key={value} aria-pressed={days === value} onClick={() => setDays(value)}>{value} {language === 'vi' ? 'ngày' : 'days'}</button>)}</div>
      <select className="repo-filter" aria-label={language === 'vi' ? 'Danh mục' : 'Category'} value={category} onChange={event => setCategory(event.target.value)}><option value="">{language === 'vi' ? 'Mọi danh mục' : 'All categories'}</option>{categories.map(value => <option key={value} value={value}>{value}</option>)}</select>
    </>} />
    {result.error && <Notice message={result.error} error onRetry={result.retry} />}
    {!result.loaded && !result.error && <div className="eval-grid" aria-busy="true"><section className="panel eval-panel eval-rank"><div className="eval-skeleton" /><div className="eval-skeleton" /><div className="eval-skeleton" /></section><aside className="eval-side"><section className="panel eval-panel"><div className="eval-skeleton" /></section></aside></div>}
    {empty && <section className="panel eval-empty">
      <h3>{language === 'vi' ? 'Chưa có dữ liệu đánh giá' : 'No evaluation data yet'}</h3>
      <p>{language === 'vi' ? 'Chạy một job, review rồi chấm điểm bằng leader. Điểm bench có thể thêm tay hoặc nhập hàng loạt.' : 'Run a job, review it, then score it as the leader. Bench scores can be added by hand or imported.'}</p>
      <pre><code>{'fleet review <taskId> --score 8 --defects 1 --verdict partial --category ui --note "…"'}</code></pre>
      <pre><code>{'fleet bench add --model <model> --benchmark "SWE-bench Verified" --score 62.4 --scale % --source web --url https://…'}</code></pre>
      <div className="eval-form-actions"><button type="button" className="chip" aria-pressed={all} onClick={() => setAll(value => !value)}>{language === 'vi' ? 'Hiện cả model chưa dùng' : 'Show unused models'}</button><button type="button" className="btn ghost" onClick={() => setBenchForm(true)}>{language === 'vi' ? 'Thêm điểm' : 'Add score'}</button><button type="button" className="btn ghost" onClick={() => openPrices()}>{language === 'vi' ? 'Sửa giá' : 'Edit prices'}</button></div>
    </section>}
    {result.loaded && !result.error && rows.length > 0 && <>
      <div className="eval-grid">
        <section className="panel eval-panel eval-rank" aria-label={language === 'vi' ? 'Bảng xếp hạng' : 'Ranking'}>
          <h4 title={formula}>{language === 'vi' ? 'Xếp hạng model' : 'Model ranking'}<span className="spacer">{result.data ? `${rows.length} ${language === 'vi' ? 'model' : 'models'}` : ''}</span>{rows.length > 8 && <button type="button" className="btn ghost" aria-expanded={expanded} onClick={() => setExpanded(true)}><Icon name="maximize" size={14} />{language === 'vi' ? 'Mở rộng' : 'Expand'}</button>}</h4>
          <RankRows rows={shown} sort={sort} onSort={onSort} onSelect={setSelected} language={language} onSelectTask={onSelectTask} onEditPrice={openPrices} />
          <p className="tablenote">{language === 'vi'
            ? 'Xếp hạng chính thức cần ≥3 run, có điểm review và model đã xác minh; dưới ngưỡng đó là “tạm thời”. Thiếu thành phần nào thì chia lại trọng số.'
            : 'An official rank needs ≥3 runs, a reviewed score and a verified model; below that a row is “provisional”. Missing components redistribute their weight.'}</p>
        </section>
        <aside className="eval-side">
          <BenchPanel rows={rows} all={all} onToggleAll={() => setAll(value => !value)} onAdd={() => setBenchForm(true)} language={language} onSelectTask={onSelectTask} onOpenPrices={() => openPrices()} key={benchVersion} />
          <SpeedPanel rows={rows} language={language} />
        </aside>
      </div>
    </>}
    {expanded && <Overlay label={language === 'vi' ? 'Bảng xếp hạng đầy đủ' : 'Full ranking'} onClose={() => setExpanded(false)} className="eval-expand-modal">
      <header className="eval-modal-head"><h3>{language === 'vi' ? 'Tất cả model' : 'All models'}</h3><button type="button" className="btn ghost" onClick={() => setExpanded(false)} aria-label={language === 'vi' ? 'Đóng' : 'Close'}><Icon name="close" size={14} /></button></header>
      <RankRows rows={rows} sort={sort} onSort={onSort} onSelect={row => { setSelected(row); setExpanded(false); }} language={language} onSelectTask={onSelectTask} onEditPrice={openPrices} />
    </Overlay>}
    <DetailPanel state={detail} language={language} onSelectTask={onSelectTask} onClose={() => setSelected(null)} onRetry={() => setDetailNonce(value => value + 1)} />
    {benchForm && <BenchForm rows={rows} language={language} onClose={() => setBenchForm(false)} onSaved={() => { setBenchVersion(value => value + 1); result.retry(); }} />}
    {prices && <PricesDialog initialKey={priceKey} language={language} onClose={() => setPrices(false)} onSaved={() => { result.retry(); setDetailNonce(value => value + 1); }} />}
  </div>;
}
