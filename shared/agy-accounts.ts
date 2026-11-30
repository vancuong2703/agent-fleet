import type { DashboardCheck } from './dashboard.js';

export interface AgyManagedAccountRecord {
  id: string;
  label: string;
  windowsUser: string;
  binPath: string;
  targetAgyBin: string;
  userCreated: boolean;
  agyInstalled: boolean;
  enabled: boolean;
  createdAt: number;
  planTier?: string | null;
}

export interface AgyAccountsRegistryFile {
  version: 1;
  updatedAt: number;
  recentDirs?: string[];
  primaryPlanTier?: string | null;
  accounts: AgyManagedAccountRecord[];
}

export interface AgyAccountInfo {
  id: string;
  label: string;
  windowsUser: string | null;
  binPath: string | null;
  isPrimary: boolean;
  userCreated: boolean;
  installed: boolean;
  enabled: boolean;
  lastCheck: DashboardCheck | null;
  planTier?: string | null;
}

export function isValidAgyAccountId(value: unknown): value is string {
  return typeof value === 'string' && /^agy(?:[2-9]\d*)?$/.test(value);
}
