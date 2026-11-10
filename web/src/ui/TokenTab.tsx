import type { ReactElement } from 'react';
import type { AgentId } from '../../../shared/types.js';
import type { RunModelUsage } from '../../../shared/model-data.js';

/** Re-exported so the table and the reducer share one merge rule. */
export { mergeUsageRows } from '../store.js';

/** A missing token count is an em dash, never a zero. */
export function formatTokenValue(value: number | null): string {
  if (typeof value !== 'number' || !Number.isFinite(value)) return '—';
  return value >= 1e6 ? `${+(value / 1e6).toFixed(1)}M` : value >= 1e3 ? `${+(value / 1e3).toFixed(1)}K` : String(value);
}

export function tokenSourceLabel(source: RunModelUsage['tokenSource']): string {
  return source === 'measured' ? 'Fleet đo' : 'CLI báo';
}

function tokenCell(value: number | null, measured: boolean): string {
  if (typeof value !== 'number' || !Number.isFinite(value)) return '—';
  return measured ? `≈${formatTokenValue(value)}` : formatTokenValue(value);
}

function creditCell(row: RunModelUsage): ReactElement {
  if (typeof row.credits !== 'number' || !Number.isFinite(row.credits)) return <>{'—'}</>;
  const value = String(+row.credits.toFixed(4));
  if (row.creditSource === 'converted') {
    return <em className="token-converted" title="Quy đổi từ tỉ lệ / 1M token.">{value}</em>;
  }
  return <>{value}</>;
}

/** Whether this tool has a per-1M cost column on the token tab. */
export function showCreditColumn(agent: AgentId): boolean {
  return agent === 'qodercli';
}

export interface TokenTabProps {
  agent: AgentId;
  rows: RunModelUsage[];
  loading: boolean;
  error: string | null;
  onRetry?: () => void;
}

/**
 * "Token" tab of the job detail: one row per (run, model) with input, cached,
 * output and reasoning tokens, the credit or quota cost and the source of every
 * number. It repaints live because the parent merges the `modelUsage` bus rows in.
 */
export function TokenTab({ agent, rows, loading, error, onRetry }: TokenTabProps) {
  if (error) {
    return <div className="token-empty"><p role="alert" className="banner banner-error">{error}</p>{onRetry && <button type="button" className="btn" onClick={onRetry}>Thử lại</button>}</div>;
  }
  if (!rows.length) {
    return <div className="token-empty" role="status">{loading ? 'Đang tải token...' : 'Chưa có dữ liệu token cho công việc này.'}</div>;
  }
  const credit = showCreditColumn(agent);
  return (
    <div className="token-tab">
      <div className="token-tablewrap">
        <table className="token-table" aria-label="Token theo model">
          <thead>
            <tr>
              <th>Model</th>
              <th>Input</th>
              <th>Cached</th>
              <th>Output</th>
              <th>Reasoning</th>
              {credit && <th>Credit</th>}
              <th className="token-source">Nguồn</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((row) => {
              const measured = row.tokenSource === 'measured';
              return (
                <tr key={`${row.runId}:${row.model}`} data-model-id={row.model} className={measured ? 'token-row-measured' : undefined}>
                  <td><span className="model-name" title={row.model}>{row.model}</span></td>
                  <td className="num">{tokenCell(row.inputTokens, measured)}</td>
                  <td className="num">{tokenCell(row.cachedInputTokens, measured)}</td>
                  <td className="num">{tokenCell(row.outputTokens, measured)}</td>
                  <td className="num">{tokenCell(row.reasoningTokens, measured)}</td>
                  {credit && <td className="num token-credit">{creditCell(row)}</td>}
                  <td className="token-source" title={measured ? '≈ Fleet tự đếm; không tính context gửi lại nên thấp hơn số nhà cung cấp tính.' : undefined}>{tokenSourceLabel(row.tokenSource)}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </div>
  );
}