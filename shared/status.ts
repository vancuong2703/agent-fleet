import type {
  AccountState,
  CurrentModel,
  DashboardAgent,
  DashboardBalance,
  DashboardCheck,
  KeyPool,
  PlanInfo,
  StartupCheckState,
} from './dashboard.js';
import type {
  CalibratedRate,
  ConversionSource,
  ModelRates,
  QuotaWindowEstimate,
} from './model-data.js';
import type { SessionUsageSummary } from './observability.js';

export type AgentRecommendation =
  | 'available'
  | 'low'
  | 'exhausted'
  | 'needs-login'
  | 'unavailable'
  | 'error'
  | 'unchecked';

export interface FleetAgentStatus {
  agent: DashboardAgent;
  title: string;
  installed: boolean;
  status: DashboardCheck['status'] | 'unchecked';
  version: string | null;
  checkedAt: number | null;
  plan: PlanInfo | null;
  account: { state: AccountState; label: string | null };
  defaultModel: string | null;
  currentModel: CurrentModel | null;
  quotaSummary: {
    remaining: number | null;
    unit: 'percent' | 'credits' | 'tokens' | 'requests' | null;
    label: string | null;
    resetAt: string | null;
  };
  windows: QuotaWindowEstimate[];
  credits: DashboardBalance | null;
  keyPools: KeyPool[];
  recommendation: AgentRecommendation;
  details: { label: string; value: string }[];
}

export interface FleetAgyAccountStatus {
  id: string;
  label: string;
  isPrimary: boolean;
  installed: boolean;
  status: DashboardCheck['status'] | 'unchecked';
  version: string | null;
  checkedAt: number | null;
  plan: PlanInfo | null;
  currentModel: CurrentModel | null;
  quotaSummary: {
    remaining: number | null;
    unit: 'percent' | 'credits' | 'tokens' | 'requests' | null;
    label: string | null;
    resetAt: string | null;
  };
  windows: QuotaWindowEstimate[];
  recommendation: AgentRecommendation;
}

export interface FleetStatusResponse {
  generatedAt: number;
  startupCheck: StartupCheckState;
  session: SessionUsageSummary;
  agents: FleetAgentStatus[];
  agyAccounts?: FleetAgyAccountStatus[];
}

export interface FleetModelStatusRow {
  id: string;
  label: string;
  pinned: boolean;
  hidden: boolean;
  manualRates: ModelRates;
  calibrated: CalibratedRate[];
  tokens7d: number | null;
  tokensPerPct5h: number | null;
  tokensPerPctWeek: number | null;
  rateSource5h: ConversionSource | null;
  rateSourceWeek: ConversionSource | null;
  estimatedRemaining5h: number | null;
  estimatedRemainingWeek: number | null;
  sessionTokens: number | null;
}

export interface FleetAgentModelsStatus {
  agent: DashboardAgent;
  title: string;
  installed: boolean;
  status: DashboardCheck['status'] | 'unchecked';
  plan: PlanInfo | null;
  defaultModel: string | null;
  currentModel: CurrentModel | null;
  verified: boolean;
  fetchedAt: number | null;
  models: FleetModelStatusRow[];
}
