import { useLanguage } from '../ui/language.js';
import { useEffect, useRef, useState, type CSSProperties, type FormEvent } from 'react';
import type { RepositoryValidation } from '../../../shared/repository.js';
import type { AgyAccountInfo } from '../../../shared/agy-accounts.js';
import type { AgentId, DepsMode, Plan, Task } from '../../../shared/types.js';
import type { AgentModelList } from '../../../shared/model-data.js';
import { parseDurationMinutes } from '../../../shared/run-diagnostics.js';
import { api, type AgentInfo } from '../api.js';
import { appStrings } from '../strings.js';
import { Icon } from './Icon.js';
import { ThinkingPicker } from './ThinkingPicker.js';
import { ModelPicker } from './ModelPicker.js';

/** The composer runs as a two-step assistant: pick the project, then hand over the work. */
export type ComposerStep = 1 | 2;

export interface RepoPathCheck {
  status: 'idle' | 'ok' | 'unknown' | 'error';
  message: string;
}

/**
 * `hint` is a local syntax/known-plan hint only. The authoritative verdict
 * (`valid` / `invalid` / `failed`) always comes from the repository validation
 * endpoint, so a newly typed path is never certified by plan lookup alone.
 */
export type RepoValidationStatus = 'idle' | 'hint' | 'checking' | 'valid' | 'invalid' | 'failed';

export interface RepoValidation {
  status: RepoValidationStatus;
  message: string;
  /** Canonical Git root returned by the server; only set for `valid`. */
  root: string | null;
  /** Cleaned input this verdict belongs to. */
  input: string;
}

const IDLE_VALIDATION: RepoValidation = { status: 'idle', message: '', root: null, input: '' };

const AGENT_IDS: AgentId[] = ['codex', 'qodercli', 'agy', 'opencode', 'dsh'];
const NEW_PLAN = '__new__';
export const COMPOSER_PREFS_KEY = 'fleet.composer';
/** Drive letter (`C:\`, `C:/`) or a UNC share (`\\server\share`). */
const WINDOWS_ABSOLUTE_PATH = /^(?:[a-zA-Z]:[\\/]|\\\\[^\\/]+[\\/][^\\/]+)/;

/** localStorage throws in private mode and inside locked-down webviews; remembering is optional. */
function composerStorage(): Storage | null {
  try { return typeof window === 'undefined' ? null : window.localStorage; } catch { return null; }
}

export function readComposerPrefs(storage: Storage | null = composerStorage()): { agent?: AgentId; planId?: string } {
  if (!storage) return {};
  try {
    const raw = storage.getItem(COMPOSER_PREFS_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as { agent?: unknown; planId?: unknown } | null;
    const prefs: { agent?: AgentId; planId?: string } = {};
    if (typeof parsed?.agent === 'string' && (AGENT_IDS as string[]).includes(parsed.agent)) prefs.agent = parsed.agent as AgentId;
    // `__new__` is a transient choice, not a plan that can be restored.
    if (typeof parsed?.planId === 'string' && parsed.planId.length > 0 && parsed.planId !== NEW_PLAN) prefs.planId = parsed.planId;
    return prefs;
  } catch { return {}; }
}

export function saveComposerPrefs(prefs: { agent: AgentId; planId?: string }, storage: Storage | null = composerStorage()): void {
  if (!storage) return;
  try {
    const payload: { agent: AgentId; planId?: string } = { agent: prefs.agent };
    if (prefs.planId) payload.planId = prefs.planId;
    storage.setItem(COMPOSER_PREFS_KEY, JSON.stringify(payload));
  } catch { /* Quota or blocked storage: ignore. */ }
}

/**
 * Explorer's "Copy as path" wraps the path in double quotes. Strip only a
 * matching surrounding pair, never a stray quote in the middle of the path.
 */
export function cleanRepoPath(value: string): string {
  let cleaned = value.trim();
  if (cleaned.length >= 2 && cleaned.startsWith('"') && cleaned.endsWith('"')) cleaned = cleaned.slice(1, -1).trim();
  return cleaned;
}

function normalizeRepoPath(value: string): string {
  return cleanRepoPath(value).replace(/\//g, '\\').replace(/\\+$/, '').toLocaleLowerCase();
}

/**
 * Map the validation endpoint response to composer state. A server-side Git
 * timeout is `valid: false` but retryable, so it must offer "Thử lại" instead
 * of reading like a definitive "not a repository" verdict.
 */
export function repoValidationFromResponse(response: RepositoryValidation, input: string): RepoValidation {
  if (response.valid && response.repoPath) {
    const branch = response.branch ? ` · nhánh ${response.branch}` : '';
    return { status: 'valid', message: `Git repo hợp lệ${branch}.`, root: response.repoPath, input };
  }
  const message = response.message || 'Đường dẫn không phải Git repo.';
  return { status: /thử lại/i.test(message) ? 'failed' : 'invalid', message, root: null, input };
}

/**
 * Local hint shown while typing and on blur. A known plan path or an unknown
 * absolute path is deliberately *not* treated as a verified Git repository;
 * the async `api.validateRepository` call decides that.
 */
export function checkRepoPath(value: string, plans: Plan[]): RepoPathCheck {
  const raw = cleanRepoPath(value);
  if (!raw) return { status: 'idle', message: '' };
  if (!WINDOWS_ABSOLUTE_PATH.test(raw)) return { status: 'error', message: 'Đường dẫn phải là đường dẫn tuyệt đối, ví dụ C:\\Projects\\my-app.' };
  const wanted = normalizeRepoPath(raw);
  const known = plans.find((plan) => normalizeRepoPath(plan.repoPath) === wanted);
  if (known) return { status: 'ok', message: `Đã dùng cho plan "${known.name}". Vẫn cần kiểm tra Git.` };
  return { status: 'unknown', message: 'Chưa có plan nào dùng đường dẫn này. Hệ thống sẽ kiểm tra Git khi rời ô nhập.' };
}

const stepListStyle: CSSProperties = { display: 'flex', flexWrap: 'wrap', alignItems: 'center', gap: 8, listStyle: 'none', margin: '0 0 18px', padding: 0 };
const rowStyle: CSSProperties = { display: 'flex', flexWrap: 'wrap', alignItems: 'center', gap: 10 };
const inlineNoteStyle: CSSProperties = { margin: 0 };

function stepChipStyle(active: boolean): CSSProperties {
  return {
    display: 'inline-flex', alignItems: 'center', gap: 6, padding: '5px 11px', borderRadius: 999, fontSize: 12,
    border: `1px solid ${active ? 'var(--accent)' : 'var(--border)'}`,
    background: active ? 'var(--accent-soft)' : 'transparent',
    color: active ? 'var(--text)' : 'var(--muted)', fontWeight: active ? 600 : 500,
  };
}

function repoStatusColor(status: RepoValidationStatus): string {
  if (status === 'invalid') return 'var(--red)';
  if (status === 'valid') return 'var(--green)';
  if (status === 'failed') return 'var(--amber)';
  return 'var(--muted)';
}

/**
 * Payload of `POST /api/tasks`. A blank model is omitted so the server keeps the
 * configured default; the optional check command and the AGY command policy are
 * only attached when they apply.
 */
export function composerTaskBody(input: {
  planId: string;
  agent: AgentId;
  account?: string | null;
  title: string;
  brief: string;
  checkCmd?: string;
  commandPolicy?: 'ask' | 'check-only' | 'auto';
  allowedCommands?: string[];
  model?: string | null;
  reasoningEffort?: string | null;
  depsMode?: DepsMode;
  timeoutMin?: number | null;
  allowedReadDirs?: string[];
  retryOnQuota?: boolean;
}): Parameters<typeof api.createTask>[0] {
  const body: Parameters<typeof api.createTask>[0] = {
    planId: input.planId,
    agent: input.agent,
    title: input.title,
    brief: input.brief,
  };
  if (input.checkCmd) body.checkCmd = input.checkCmd;
  if (input.depsMode) body.depsMode = input.depsMode;
  if (typeof input.timeoutMin === 'number' && input.timeoutMin > 0) body.timeoutMin = input.timeoutMin;
  if (input.retryOnQuota) body.retryOnQuota = input.retryOnQuota;
  if (input.agent === 'agy') {
    if (input.account && input.account !== 'agy') body.account = input.account;
    if (input.commandPolicy) body.commandPolicy = input.commandPolicy;
    if (input.commandPolicy === 'check-only' && input.allowedCommands && input.allowedCommands.length > 0) body.allowedCommands = input.allowedCommands;
    if (input.allowedReadDirs && input.allowedReadDirs.length > 0) body.allowedReadDirs = input.allowedReadDirs;
  } else if (input.agent === 'dsh') {
    if (input.commandPolicy === 'ask' || input.commandPolicy === 'auto') body.commandPolicy = input.commandPolicy;
  }
  const model = input.model?.trim();
  if (model) body.model = model;
  if (input.reasoningEffort) body.reasoningEffort = input.reasoningEffort;
  return body;
}

function formatAgyAccountOption(acc: AgyAccountInfo): string {
  const fiveH = acc.lastCheck?.quotaWindows?.filter((w) => w.window === '5h' && w.remainingPct !== null) ?? [];
  const pct = fiveH.length > 0 ? Math.min(...fiveH.map((w) => Math.round(w.remainingPct!))) : null;
  return `${acc.id} · ${acc.label}${pct !== null ? ` (5h: ${pct}%)` : ''}`;
}

export function TaskComposer({ plans, initialPlanId, onClose, onCreated }: { plans: Plan[]; initialPlanId?: string; onClose: () => void; onCreated: (task: Task) => void }) {
  const { t } = useLanguage();
  const [prefs] = useState(() => readComposerPrefs());
  const rememberedPlan = prefs.planId && plans.some((plan) => plan.id === prefs.planId) ? prefs.planId : undefined;
  const [step, setStep] = useState<ComposerStep>(1);
  const [planId, setPlanId] = useState(rememberedPlan ?? initialPlanId ?? plans[0]?.id ?? NEW_PLAN);
  const [planName, setPlanName] = useState('');
  const [repoPath, setRepoPath] = useState('');
  const [repoValidation, setRepoValidation] = useState<RepoValidation>(IDLE_VALIDATION);
  const [title, setTitle] = useState('');
  const [brief, setBrief] = useState('');
  const [check, setCheck] = useState('');
  const [agent, setAgent] = useState<AgentId>(prefs.agent ?? 'codex');
  const [agents, setAgents] = useState<AgentInfo[]>([]);
  const [agyAccounts, setAgyAccounts] = useState<AgyAccountInfo[]>([]);
  const [agyAccount, setAgyAccount] = useState<string>('agy');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [depsMode, setDepsMode] = useState<DepsMode | ''>('');
  const [timeoutInput, setTimeoutInput] = useState('');
  const [allowedReadDirs, setAllowedReadDirs] = useState('');
  const [detectionError, setDetectionError] = useState<string | null>(null);
  const [detecting, setDetecting] = useState(false);
  const [commandPolicy, setCommandPolicy] = useState<'ask' | 'check-only' | 'auto'>('auto');
  const [dshAuto, setDshAuto] = useState(false);
  const [allowedCommands, setAllowedCommands] = useState('');
  const [model, setModel] = useState<string | null>(null);
  const [reasoningEffort, setReasoningEffort] = useState<string | null>(null);
  const [modelList, setModelList] = useState<AgentModelList | null>(null);
  const [modelLoading, setModelLoading] = useState(false);
  const [modelError, setModelError] = useState<string | null>(null);
  const formRef = useRef<HTMLFormElement>(null);
  const planRef = useRef<HTMLSelectElement>(null);
  const titleRef = useRef<HTMLInputElement>(null);
  // Latest-value refs let async validation compare its verdict with the live form state.
  const repoPathRef = useRef(repoPath);
  const planIdRef = useRef(planId);
  const plansRef = useRef(plans);
  const rememberedPlanRef = useRef(rememberedPlan);
  const validationSeq = useRef(0);
  const validationCache = useRef<{ input: string; promise: Promise<RepoValidation> } | null>(null);
  const mountedRef = useRef(true);
  repoPathRef.current = repoPath;
  planIdRef.current = planId;
  plansRef.current = plans;

  useEffect(() => {
    mountedRef.current = true;
    return () => { mountedRef.current = false; validationSeq.current += 1; };
  }, []);

  useEffect(() => { (step === 1 ? planRef.current : titleRef.current)?.focus(); }, [step]);

  // The model catalogue follows the chosen CLI; a new CLI starts on its default.
  useEffect(() => {
    let active = true;
    setModel(null);
    setReasoningEffort(null);
    setModelList(null);
    setModelError(null);
    setModelLoading(true);
    void api.agentModels(agent).then(
      (list) => { if (active) setModelList(list); },
      (cause) => { if (active) setModelError(cause instanceof Error ? cause.message : String(cause)); },
    ).finally(() => { if (active) setModelLoading(false); });
    return () => { active = false; };
  }, [agent]);

  useEffect(() => {
    if (agent !== 'agy') {
      setAgyAccount('agy');
      setAgyAccounts([]);
      return;
    }
    let active = true;
    void api.agyAccounts().then(
      (list) => {
        if (!active || !Array.isArray(list)) return;
        setAgyAccounts(list);
        const installed = list.filter((entry) => entry.installed);
        if (installed.length > 0 && !installed.some((entry) => entry.id === 'agy')) {
          setAgyAccount(installed[0]!.id);
        }
      },
      () => { if (active) setAgyAccounts([]); },
    );
    return () => { active = false; };
  }, [agent]);

  const refreshModels = () => {
    setModelLoading(true);
    void api.agentModels(agent, true).then(
      (list) => { setModelList(list); setModelError(null); },
      (cause) => { setModelError(cause instanceof Error ? cause.message : String(cause)); },
    ).finally(() => setModelLoading(false));
  };

  // Remember choices as soon as they change, so closing or cancelling the composer keeps them.
  useEffect(() => {
    const validPlan = planId !== NEW_PLAN && plans.some((plan) => plan.id === planId);
    if (validPlan) rememberedPlanRef.current = planId;
    const planToRemember = validPlan ? planId : rememberedPlanRef.current;
    saveComposerPrefs({ agent, ...(planToRemember ? { planId: planToRemember } : {}) });
  }, [agent, planId, plans]);

  const detect = async () => { setDetecting(true); try { const list = await api.agents(); setAgents(list); const ready = list.find((entry) => entry.ok); if (ready && !list.some((entry) => entry.id === agent)) setAgent(ready.id); setDetectionError(null); } catch { setDetectionError('Chưa dò được agent. Có thể chọn agent và thử giao việc.'); } finally { setDetecting(false); } };
  useEffect(() => {
    const escape = (event: KeyboardEvent) => { if (event.key === 'Escape' && !busy) onClose(); };
    document.addEventListener('keydown', escape); return () => document.removeEventListener('keydown', escape);
  }, [onClose, busy]);

  const newPlan = planId === NEW_PLAN;

  function cancelPendingValidation(): void {
    validationSeq.current += 1;
    validationCache.current = null;
  }

  /** Local hint while typing; never authoritative. */
  function changeRepoPath(value: string): void {
    setRepoPath(value);
    repoPathRef.current = value;
    cancelPendingValidation();
    const hint = checkRepoPath(value, plans);
    if (!hint.message) { setRepoValidation(IDLE_VALIDATION); return; }
    setRepoValidation({ status: hint.status === 'error' ? 'invalid' : 'hint', message: hint.message, root: null, input: cleanRepoPath(value) });
  }

  /** Async Git check. Only the newest request for the current input may update the UI. */
  function validateRepo(force = false): Promise<RepoValidation> {
    const input = cleanRepoPath(repoPathRef.current);
    const hint = checkRepoPath(input, plansRef.current);
    const finish = (result: RepoValidation): RepoValidation => { setRepoValidation(result); return result; };
    if (!input) { cancelPendingValidation(); return Promise.resolve(finish({ status: 'invalid', message: 'Nhập đường dẫn Git repo trước khi tiếp tục.', root: null, input })); }
    if (hint.status === 'error') { cancelPendingValidation(); return Promise.resolve(finish({ status: 'invalid', message: hint.message, root: null, input })); }
    if (planIdRef.current !== NEW_PLAN) return Promise.resolve({ ...IDLE_VALIDATION, input });
    const cached = validationCache.current;
    if (!force && cached && cached.input === input) return cached.promise;
    const seq = ++validationSeq.current;
    setRepoValidation({ status: 'checking', message: 'Đang kiểm tra Git repo...', root: null, input });
    let entry: { input: string; promise: Promise<RepoValidation> };
    let timer: ReturnType<typeof setTimeout> | undefined;
    // The server bounds Git at 3 s; this guards an unreachable server as well.
    const timeout = new Promise<RepositoryValidation>((resolve) => {
      timer = setTimeout(() => resolve({ valid: false, repoPath: null, branch: null, message: 'Kiểm tra Git quá thời gian; hãy thử lại.' }), 8_000);
    });
    const settled = Promise.race([api.validateRepository(input), timeout])
      .then((response) => repoValidationFromResponse(response, input))
      .catch((cause): RepoValidation => ({
        status: 'failed',
        message: `Không kiểm tra được Git repo: ${cause instanceof Error ? cause.message : String(cause)}. Bấm "Thử lại" để kiểm tra lại.`,
        root: null, input,
      })).then((result) => {
        if (timer !== undefined) clearTimeout(timer);
        // A failed request is retryable, so it must not be served from the cache.
        if (result.status === 'failed' && validationCache.current === entry) validationCache.current = null;
        // Ignore a late verdict from a path, plan or component that is no longer current.
        if (mountedRef.current && seq === validationSeq.current && cleanRepoPath(repoPathRef.current) === input && planIdRef.current === NEW_PLAN) {
          setRepoValidation(result);
        }
        return result;
      });
    entry = { input, promise: settled };
    validationCache.current = entry;
    return settled;
  }

  function cancelValidationForPlanChange(value: string): void {
    setPlanId(value);
    planIdRef.current = value;
    cancelPendingValidation();
    setRepoValidation(IDLE_VALIDATION);
    setError(null);
  }

  async function submit() {
    if (busy) return;
    const canonicalRoot = repoValidation.status === 'valid' && repoValidation.input === cleanRepoPath(repoPath) ? repoValidation.root : null;
    if (newPlan && !canonicalRoot) {
      setError('Kiểm tra Git repo ở bước 1 trước khi giao việc.');
      setStep(1);
      return;
    }
    let parsedTimeout: number | undefined;
    if (timeoutInput.trim()) {
      const val = parseDurationMinutes(timeoutInput.trim());
      if (val === null) {
        setError(t('Invalid timeout duration. Example: 45m, 1h, 90s.', 'Thời gian giới hạn không hợp lệ. Ví dụ: 45m, 1h, 90s.'));
        return;
      }
      parsedTimeout = val;
    }
    setBusy(true); setError(null);
    try {
      let targetId = planId;
      if (targetId === NEW_PLAN) {
        const plan = await api.createPlan({
          name: planName.trim(),
          repoPath: canonicalRoot!,
          ...(depsMode ? { depsMode } : {}),
        });
        targetId = plan.id;
        // Preserve a successful plan if agent startup fails, so retry never creates duplicates.
        setPlanId(plan.id);
        setRepoValidation({ status: 'valid', message: 'Git repo hợp lệ.', root: plan.repoPath, input: cleanRepoPath(repoPath) });
      }
      saveComposerPrefs({ agent, planId: targetId });
      const allowed = allowedCommands.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
      const readDirs = allowedReadDirs.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
      const task = await api.createTask(composerTaskBody({
        planId: targetId,
        agent,
        account: agent === 'agy' ? agyAccount : undefined,
        title: title.trim(),
        brief,
        checkCmd: check.trim() || undefined,
        commandPolicy: agent === 'agy' ? commandPolicy : agent === 'dsh' ? (dshAuto ? 'auto' : 'ask') : undefined,
        allowedCommands: agent === 'agy' ? allowed : undefined,
        model,
        reasoningEffort,
        depsMode: depsMode || undefined,
        timeoutMin: parsedTimeout,
        allowedReadDirs: agent === 'agy' && readDirs.length > 0 ? readDirs : undefined,
      }));
      onCreated(task);
    } catch (cause) {
      const message = cause instanceof Error ? cause.message : String(cause);
      if (newPlan && /invalid git repository/i.test(message)) {
        setRepoValidation({ status: 'invalid', message: 'Đường dẫn không phải Git repo.', root: null, input: cleanRepoPath(repoPath) });
        setStep(1);
        setError('Đường dẫn không phải Git repo. Kiểm tra lại đường dẫn rồi thử lại.');
      } else setError(message);
    } finally { setBusy(false); }
  }

  async function goNext() {
    if (busy) return;
    if (planIdRef.current !== NEW_PLAN) {
      if (!plansRef.current.some((plan) => plan.id === planIdRef.current)) { setError('Chọn một plan trước khi sang bước giao việc.'); return; }
      setError(null); setStep(2); return;
    }
    if (!planName.trim()) { setError('Điền tên plan trước khi sang bước giao việc.'); return; }
    setError(null);
    // The live Git verdict — not the local hint or a remembered plan — gates step 2.
    const result = await validateRepo();
    if (!mountedRef.current) return;
    if (result.status !== 'valid' || !result.root) {
      setError(result.status === 'failed' ? result.message : `${result.message} Kiểm tra lại đường dẫn Git repo.`);
      return;
    }
    setStep(2);
  }

  /** One primary action for the button, Enter and Ctrl+Enter. Ctrl+Enter goes through the form so native required validation still runs. */
  function handleSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (step === 1) void goNext(); else void submit();
  }

  const choices: Array<Pick<AgentInfo, 'id' | 'ok'> & { reason?: string; version?: string }> = agents.length ? agents : AGENT_IDS.map((id) => ({ id, ok: true }));
  const selected = agents.find((entry) => entry.id === agent);
  const badge = detecting
    ? { label: t("Checking CLI…", "Đang kiểm tra CLI..."), className: '' }
    : selected ? (selected.ok ? { label: selected.version ? `CLI sẵn sàng · ${selected.version}` : t("CLI ready", "CLI sẵn sàng"), className: 'status-done' } : { label: t("CLI unavailable", "CLI chưa sẵn sàng"), className: 'status-failed' })
      : { label: t("CLI not checked", "Chưa kiểm tra CLI"), className: '' };
  const projectLabel = newPlan ? (planName.trim() || 'Plan mới') : plans.find((plan) => plan.id === planId)?.name ?? planId;
  const installedAgyAccounts = agyAccounts.filter((entry) => entry.installed);
  const showAgyAccountPicker = agent === 'agy' && (installedAgyAccounts.length > 1 || agyAccounts.some((entry) => !entry.isPrimary && entry.installed));

  return <div className="modal-overlay" role="presentation"><section className="modal composer-modal" role="dialog" aria-modal="true" aria-labelledby="composer-title">
    <div className="composer-heading"><div><span className="eyebrow">{appStrings.eyebrows.workspace}</span><h2 id="composer-title">{t("New job", "Giao một công việc mới")}</h2></div><button className="icon-button" title={t("Close job composer", "Đóng tạo công việc")} aria-label={t("Close job composer", "Đóng tạo công việc")} onClick={onClose} disabled={busy}><Icon name="close" /></button></div>
    <form ref={formRef} onSubmit={handleSubmit} onKeyDown={(event) => { if (event.key === 'Enter' && (event.ctrlKey || event.metaKey)) { event.preventDefault(); formRef.current?.requestSubmit(); } }} data-step={step}>
      <ol className="composer-steps" aria-label={t("Job creation steps", "Các bước giao việc")}>
        <li><span className="composer-step" aria-current={step === 1 ? 'step' : undefined}>{t("1. Project", "1. Dự án")}</span></li>
        <li><span className="composer-step" aria-current={step === 2 ? 'step' : undefined}>{t("2. Request", "2. Giao việc")}</span></li>
      </ol>
      {step === 1 ? <>
        <div className="form-row">
          <div className="field-card">
            <div className="field-card-head">
              <label htmlFor="composer-plan-select" className="field-card-label">{t("Project / plan", "Dự án / plan")}</label>
              <span className="field-card-meta">{newPlan ? t("New plan", "Tạo mới") : `${plans.length} plans`}</span>
            </div>
            <select
              id="composer-plan-select"
              ref={planRef}
              aria-label={t("Project / plan", "Dự án / plan")}
              value={planId}
              onChange={(event) => cancelValidationForPlanChange(event.target.value)}
            >
              {plans.map((plan) => <option key={plan.id} value={plan.id}>{plan.name}</option>)}
              {planId !== NEW_PLAN && !plans.some((plan) => plan.id === planId) && <option value={planId}>{planName || planId}</option>}
              <option value={NEW_PLAN}>{t("+ Create a plan", "+ Tạo plan mới")}</option>
            </select>
          </div>
          <div className="field-card">
            <div className="field-card-head">
              <label htmlFor="composer-agent-select" className="field-card-label">Agent</label>
              <span className="field-card-meta">{selected?.version ? `v${selected.version}` : selected?.ok ? 'Ready' : ''}</span>
            </div>
            <select
              id="composer-agent-select"
              aria-label="Agent"
              value={agent}
              onChange={(event) => setAgent(event.target.value as AgentId)}
            >
              {choices.map((entry) => <option key={entry.id} value={entry.id}>{entry.id}{entry.ok ? '' : ' · chưa sẵn sàng'}</option>)}
              {!choices.some((entry) => entry.id === agent) && <option value={agent}>{agent}</option>}
            </select>
          </div>
        </div>
        <div className="composer-agent-check" style={{ display: 'flex', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
          <span className={`status-badge ${badge.className}`} role="status">{badge.label}</span>
          <span className="small-note" style={inlineNoteStyle}>{agents.length ? t("From the latest manual check.", "Từ lần kiểm tra thủ công gần nhất.") : t("No CLI check run yet.", "Chưa chạy kiểm tra CLI.")}</span>
          <button type="button" className="text-button" onClick={() => void detect()} disabled={detecting}>{detecting ? t("Checking…", "Đang kiểm tra...") : 'Kiểm tra agent'}</button>
          {selected && !selected.ok && selected.reason && <span className="small-note" style={inlineNoteStyle}>{selected.reason}</span>}
        </div>
        {showAgyAccountPicker && (
          <div className="field-card">
            <div className="field-card-head">
              <label htmlFor="composer-agy-account" className="field-card-label">{t('AGY account', 'Tài khoản AGY')}</label>
              <span className="field-card-meta">{installedAgyAccounts.length} {t('accounts', 'tài khoản')}</span>
            </div>
            <select
              id="composer-agy-account"
              aria-label={t('AGY account', 'Tài khoản AGY')}
              value={agyAccount}
              onChange={(event) => setAgyAccount(event.target.value)}
            >
              {installedAgyAccounts.map((acc) => (
                <option key={acc.id} value={acc.id}>{formatAgyAccountOption(acc)}</option>
              ))}
            </select>
          </div>
        )}
        <div className="field-card">
          <div className="field-card-head">
            <label htmlFor="composer-deps-mode" className="field-card-label">{t("Dependencies mode", "Chế độ thư viện (depsMode)")}</label>
            <span className="field-card-meta">node_modules</span>
          </div>
          <select
            id="composer-deps-mode"
            aria-label={t("Dependencies mode", "Chế độ thư viện (depsMode)")}
            value={depsMode}
            onChange={(event) => setDepsMode(event.target.value as DepsMode | '')}
          >
            <option value="">{t("Default (link junction)", "Mặc định (link junction)")}</option>
            <option value="copy">copy</option>
            <option value="install">install</option>
            <option value="none">none</option>
          </select>
        </div>
        <ModelPicker agent={agent} list={modelList} value={model} onChange={value => { setModel(value); setReasoningEffort(null); }} loading={modelLoading} error={modelError} onRefresh={refreshModels} />
        <ThinkingPicker agent={agent} model={model ?? modelList?.defaultModel ?? null} value={reasoningEffort} onChange={setReasoningEffort} />
        {newPlan && (
          <div className="new-plan-fields">
            <div className="field-card">
              <div className="field-card-head">
                <label htmlFor="composer-new-plan-name" className="field-card-label">{t("Plan name", "Tên plan")}</label>
              </div>
              <input
                id="composer-new-plan-name"
                aria-label={t("Plan name", "Tên plan")}
                required
                value={planName}
                onChange={(event) => setPlanName(event.target.value)}
                placeholder="Tên dự án hoặc đợt công việc"
              />
            </div>
            <div className="field-card">
              <div className="field-card-head">
                <label htmlFor="composer-new-repo-path" className="field-card-label">Đường dẫn Git repository</label>
                <span className="field-card-meta">{repoValidation.status !== 'idle' ? repoValidation.status : ''}</span>
              </div>
              <input
                id="composer-new-repo-path"
                aria-label="Đường dẫn Git repository"
                required
                value={repoPath}
                onChange={(event) => changeRepoPath(event.target.value)}
                onBlur={() => { if (planIdRef.current === NEW_PLAN) void validateRepo(); }}
                aria-invalid={repoValidation.status === 'invalid' ? true : undefined}
                aria-describedby={repoValidation.status === 'idle' ? undefined : 'composer-repo-status'}
                aria-busy={repoValidation.status === 'checking'}
                placeholder="C:\\Projects\\my-app"
                spellCheck={false}
              />
            </div>
            {/* Reserved height: revealing this line on blur must not move the buttons under the pointer and swallow a click. */}
            <p id="composer-repo-status" role="status" className="small-note" style={{ margin: '-4px 0 12px', minHeight: '3.2em', color: repoStatusColor(repoValidation.status) }}>
              {repoValidation.message}
              {repoValidation.status === 'failed' && <> <button type="button" className="text-button" onClick={() => void validateRepo(true)}>Thử lại</button></>}
            </p>
          </div>
        )}
        <p className="composer-note">Bước 1 chọn dự án và agent. Bước 2 mô tả công việc cần giao.</p>
      </> : <>
        <p className="composer-project-summary small-note" style={{ margin: '0 0 14px' }}>Dự án: <strong>{projectLabel}</strong> · Agent: <strong>{agent}{agent === 'agy' && agyAccount !== 'agy' ? ` (${agyAccount})` : ''}</strong></p>
        <div className="field-card">
          <div className="field-card-head">
            <label htmlFor="composer-task-title" className="field-card-label">Tên công việc</label>
            <span className="field-card-meta">{title.length}/240</span>
          </div>
          <input
            id="composer-task-title"
            ref={titleRef}
            aria-label="Tên công việc"
            required
            maxLength={240}
            value={title}
            onChange={(event) => setTitle(event.target.value)}
            placeholder="Ví dụ: Hoàn thiện màn hình cài đặt"
          />
        </div>
        <div className="field-card">
          <div className="field-card-head">
            <label htmlFor="composer-task-brief" className="field-card-label">Nội dung giao việc</label>
            <span className="field-card-meta">{brief.split(/\s+/).filter(Boolean).length} words</span>
          </div>
          <textarea
            id="composer-task-brief"
            aria-label="Nội dung giao việc"
            required
            rows={6}
            value={brief}
            onChange={(event) => setBrief(event.target.value)}
            placeholder="Mục tiêu, phạm vi thay đổi và tiêu chí hoàn thành..."
          />
        </div>
        <div className="field-card">
          <div className="field-card-head">
            <label htmlFor="composer-task-check" className="field-card-label">{t("Check command ", "Lệnh kiểm tra ")}</label>
            <span className="field-card-meta">({t("optional", "tuỳ chọn")})</span>
          </div>
          <input
            id="composer-task-check"
            aria-label={t("Check command (optional)", "Lệnh kiểm tra (tuỳ chọn)")}
            value={check}
            onChange={(event) => setCheck(event.target.value)}
            placeholder="npm test"
            spellCheck={false}
          />
        </div>
        <div className="field-card">
          <div className="field-card-head">
            <label htmlFor="composer-task-timeout" className="field-card-label">{t("Timeout", "Thời gian giới hạn")}</label>
            <span className="field-card-meta">({t("optional", "tuỳ chọn")})</span>
          </div>
          <input
            id="composer-task-timeout"
            aria-label={t("Timeout (optional)", "Thời gian giới hạn (tuỳ chọn)")}
            value={timeoutInput}
            onChange={(event) => setTimeoutInput(event.target.value)}
            placeholder={t("System default (e.g. 45m)", "Mặc định hệ thống (vd: 45m)")}
            spellCheck={false}
          />
        </div>
        {agent === 'agy' && <fieldset className="command-policy"><legend>Quyền lệnh AGY cho lần chạy này</legend><label className="check-field"><input type="checkbox" checked={commandPolicy === 'auto'} onChange={(event) => setCommandPolicy(event.target.checked ? 'auto' : 'ask')} />Tự duyệt lệnh terminal (công việc này)</label><p className="small-note">Quyền chỉ áp dụng lần chạy này; ghi nhật ký. Agent có thể chạy lệnh trong worktree để hoàn thành công việc.</p>{commandPolicy !== 'auto' && <div className="field-card" style={{ marginTop: 8 }}><div className="field-card-head"><label htmlFor="composer-policy-select" className="field-card-label">Phạm vi cho phép</label></div><select id="composer-policy-select" aria-label="Phạm vi quyền AGY" value={commandPolicy} onChange={(event) => setCommandPolicy(event.target.value as 'ask' | 'check-only')}><option value="ask">Hỏi quyền theo mặc định của AGY</option><option value="check-only">Chỉ lệnh kiểm tra và danh sách cho phép</option></select></div>}{commandPolicy === 'check-only' && <div className="field-card" style={{ marginTop: 8 }}><div className="field-card-head"><label htmlFor="composer-allowed-cmds" className="field-card-label">Lệnh được cho phép thêm</label></div><textarea id="composer-allowed-cmds" rows={3} value={allowedCommands} onChange={(event) => setAllowedCommands(event.target.value)} placeholder={'npm test\nnode check.cjs'} /></div>}<div className="field-card" style={{ marginTop: 8 }}><div className="field-card-head"><label htmlFor="composer-allowed-read-dirs" className="field-card-label">{t("Extra read directories", "Thư mục đọc thêm (allowedReadDirs, mỗi dòng 1 đường dẫn)")}</label></div><textarea id="composer-allowed-read-dirs" rows={2} value={allowedReadDirs} onChange={(event) => setAllowedReadDirs(event.target.value)} placeholder={'C:\\docs\nC:\\shared-data'} /></div></fieldset>}
        {agent === 'dsh' && (
          <fieldset className="command-policy">
            <legend>Sandbox DSH cho lần chạy này</legend>
            <label className="check-field">
              <input type="checkbox" checked={dshAuto} onChange={(event) => setDshAuto(event.target.checked)} />
              Tắt sandbox DSH (danger-full-access cho công việc này)
            </label>
            <p className="small-note">
              Mặc định dùng workspace-write an toàn (tự từ chối leo thang quyền; Fleet tạo commit qua .fleet/commit-message.txt và chạy lệnh kiểm tra bên ngoài). Chỉ bật khi cần DSH tự chạy Vitest/Vite hoặc git commit trong phiên.
            </p>
          </fieldset>
        )}
        <p className="composer-note">Agent làm việc trong Git worktree riêng. Bạn xem thay đổi và duyệt Merge khi hoàn tất. Nhấn Ctrl+Enter để giao việc.</p>
      </>}
      {detectionError && <p className="muted">{detectionError}</p>}{error && <p className="banner banner-error" role="alert">{error}</p>}
      <div className="modal-actions">{step === 2 && <button className="action-btn" type="button" onClick={() => { setError(null); setStep(1); }} disabled={busy}>{t("Back", "Quay lại")}</button>}<button className="action-btn" type="button" onClick={onClose} disabled={busy}>{t("Cancel", "Huỷ")}</button>{step === 1
        ? <button className="action-btn action-primary" type="submit" disabled={busy} aria-label={t("Continue", "Tiếp tục")}>{t("Continue", "Tiếp tục")}<Icon name="arrow" size={16} /></button>
        : <button className="action-btn action-primary" type="submit" disabled={busy} aria-label={busy ? t("Preparing…", "Đang chuẩn bị...") : t("Dispatch job", "Giao việc")}>{busy ? t("Preparing…", "Đang chuẩn bị...") : t("Dispatch job", "Giao việc")}<Icon name="arrow" size={16} /></button>}</div>
    </form>
  </section></div>;
}
