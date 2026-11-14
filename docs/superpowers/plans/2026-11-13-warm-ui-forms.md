# Implementation Plan: Warm Paper UI & Unified Forms Redesign

- **Status:** Đã triển khai trong `2.7.35` (2026-11-14)
- **Design Spec:** [docs/superpowers/specs/2026-11-13-warm-ui-forms-design.md](../specs/2026-11-13-warm-ui-forms-design.md)
- **Release Target:** `2.7.35`

---

## Global Constraints

1. **Preserve Light Default & Dark Mode:** Do NOT alter computed Light `plain` palette (`data-style="plain"` default `body` must stay `rgb(255, 255, 255)`) or `:root[data-theme="dark"]` polarity.
2. **Scoped Dark Overrides:** Every CSS custom property added for `:root[data-style="warm"]` MUST also be explicitly defined in `:root`, `:root[data-theme="dark"]`, `:root[data-theme="dark"][data-style="plain"|"warm"]`, and `@media (prefers-color-scheme: dark) { :root:not([data-theme="light"]) }` so Warm tokens never leak into Dark theme.
3. **E2E Selector & Accessibility Contracts:**
   - Keep exact label text / `aria-label` associations (`htmlFor` + `id` when header meta is rendered beside labels), dialog titles, button names, `.appearance-trigger.settings-trigger`, `.appearance-popover.settings-modal` (centered), `.settings-gear`, `.settings-backdrop`, `.settings-close`, `.appearance-reset`.
   - `.composer-agent-check` keeps `display: flex` with `>= 4px` gap (`composer.spec.ts`).
   - `.eval-price-row` contains zero `<select>` elements (`eval-entered-price.spec.ts`).
   - Zero horizontal overflow (`scrollWidth <= clientWidth + 1`) at `375px`, `768px`, `1440px`, `1920px`.
4. **Anti-Slop Craft (`ui_linter.py`):** Zero `transition: all`, zero `outline: none`, zero `<div onClick>` / `<span onClick>`.

---

## Parallel Execution Tasks

### Task 1 — Worker A: Warm Paper Preset & Dashboard/Jobs Shell CSS
- **Files:** `web/src/styles/reference.css`, `web/src/styles/reference-dashboard.css`, `web/src/styles/reference-jobs.css`
- **Changes:**
  - Define `--topbar-bg`, `--panel-border`, `--panel-radius`, `--btn-radius`, `--btn-primary-shadow`, `--nav-transform`, `--nav-tracking`, `--nav-active-shadow`, `--main-shell-shadow`, `--field-card-bg`, `--field-card-border`, `--input-bg`, `--input-radius`.
  - Apply Crypto-Admin-inspired Warm Paper values inside `:root[data-style="warm"]` (`--canvas-bg: #F6F3EC`, `--side-bg: #FFFFFF`, `--topbar-bg: #FFFFFF`, `--surface: #FFFFFF`, `--surface-2: #F3F4F8`, `--r: 16px`, `--panel-radius: 16px`, `--btn-radius: 999px`, `--nav-transform: none`, `--nav-tracking: 0`, diffused `--shadow`, near-borderless `--panel-border`).
  - Reset all new variables in Dark blocks cleanly.
  - Consume new variables on `.topbar`, `.nav`, `.btn`, `.panel`, `.zones > .card`, `.badge`, `.appearance-popover.settings-modal`, and `.jobs-head`.

### Task 2 — Worker B: Shared Form Primitives, TaskComposer, Pickers, Retry & Settings Modal
- **Files:** `web/src/styles/workflow.css`, `web/src/styles/model.css`, `web/src/components/TaskComposer.tsx`, `web/src/components/ThinkingPicker.tsx`, `web/src/components/ModelPicker.tsx`, `web/src/components/TaskActions.tsx`, `web/src/ui/AppearanceMenu.tsx`
- **Changes:**
  - Add `.field-card`, `.field-card-head`, `.field-card-meta`, `.composer-steps` pill track, `.retry-form` sub-panel styling, clean `.modal` / `.modal-actions` styling in `workflow.css`; refine trigger & popover in `model.css`.
  - Refactor `TaskComposer.tsx`, `ThinkingPicker.tsx`, `ModelPicker.tsx`, `TaskActions.tsx` markup to group inputs inside `.field-card` wells with crisp label + meta row using `<label htmlFor>`.
  - Upgrade `AppearanceMenu.tsx` settings sections with `--surface-2` option cards and mini visual surface swatches inside White/Warm preset buttons.

### Task 3 — Worker C: Eval Forms (`PriceEditor`, `BenchForm`, Toolbar) & `Jobs.tsx` Filter Bar
- **Files:** `web/src/styles/reference-compare.css`, `web/src/ui/PriceEditor.tsx`, `web/src/ui/Eval.tsx`, `web/src/ui/Jobs.tsx`
- **Changes:**
  - Upgrade `.eval-toolbar`, `.eval-modal`, `.eval-form`, `.eval-price-toolbar`, `.eval-price-row` in `reference-compare.css` to Quick-Exchange-style grouped wells, pill filter buttons, aligned `tabular-nums` inputs, and responsive 375px wrapping.
  - Refine `PriceEditor.tsx`, `Eval.tsx` (`BenchForm` + toolbar), and `Jobs.tsx` toolbar classes without disturbing any E2E labels, selectors, or single-line header invariants.

### Task 4 — Verification, Visual Audit & Desktop Packaging (Leader)
- Extend `test/e2e/appearance.spec.ts` to assert computed Warm Paper tokens (`#F6F3EC` / cream canvas vs `#FFFFFF` sidebar + zero overflow).
- Run `ui_linter.py`, `tsc --noEmit`, `npm run build:web`, `vitest`, Playwright E2E suite, and inspect headless screenshots via `read_file`.
- Bump version `2.7.33` -> `2.7.34`, add `docs/releases/2.7.34.md`, update status + `docs/README.md`, package desktop app (`scripts/package-desktop.ps1 -OutputName AgentFleet-2.7.34`), run `test/release.test.ts` + `tsc`, run `graphify update .`, and commit locally on `main`.
