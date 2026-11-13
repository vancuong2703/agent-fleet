import type { FastifyInstance } from 'fastify';
import { loadPrices } from './model-prices.js';
import { FleetError } from './service.js';
import type { Store } from './store.js';
import { computeUsageReport } from './usage-report.js';

export function registerUsageReportRoutes(routes: FastifyInstance, { store }: { store: Store }): void {
  routes.get<{ Querystring: { days?: string } }>('/api/usage-report', async request => {
    const raw = request.query.days;
    const days = raw === undefined ? 7 : typeof raw === 'string' && /^\d+$/.test(raw) ? Number(raw) : Number.NaN;
    if (!Number.isInteger(days) || days < 1 || days > 365) {
      throw new FleetError('bad_request', 'days must be an integer between 1 and 365');
    }
    return computeUsageReport(store, loadPrices(), days);
  });
}
