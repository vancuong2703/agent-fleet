# Design Spec: Warm Paper UI & Unified Forms Redesign (2026-11-13)

- **Status:** Đã triển khai — `2.7.35` (2026-11-14)
- **Scope:** Redesign Light `Warm paper` (`[data-style="warm"]`) surface preset + modernize all forms, filter toolbars, and modal editors across `plain`, `warm`, and `dark` themes, inspired by `media_1794577299266_065ccd4e.jpg` (Crypto Admin Dashboard).
- **Non-goals:**
  - Leave Light `White (default)` (`[data-style="plain"]`) canvas/sidebar palette untouched (`test/e2e/appearance.spec.ts` pins `data-style="plain"` default and `body` `#FFFFFF`).
  - Preserve `[data-theme="dark"]` dark slate polarity and contrast hierarchy.
  - No backend/API payload changes and no breaking changes to ARIA labels, roles, or E2E selector hooks.

---

## 1. Visual Architecture — Warm Paper Preset (`[data-style="warm"]`)

### 1.1 Color & Elevation Token Architecture

All preset differences are expressed via CSS custom properties in `web/src/styles/reference.css` so `:root[data-theme="dark"]` and `@media (prefers-color-scheme: dark)` always override cleanly without CSS specificity collisions.

| Token | Plain (unchanged base) | Warm (`[data-style="warm"]`) | Dark (`[data-theme="dark"]`) | Purpose |
|---|---|---|---|---|
| `--bg` | `#FFFFFF` | `#FAF8F4` | `#0E1420` | Document base |
| `--canvas-bg` | `#F4F7FB` | `#F6F3EC` | `#0E1420` | Soft cream main content backdrop |
| `--side-bg` | `#E8F0FA -> #DFEAFA` | `#FFFFFF` | `#090E17 -> #0C1320` | Crisp pure-white left rail in Warm |
| `--side-border` | `#D1DEF0` | `rgba(30, 41, 59, 0.07)` | `#1E293B` | Subtle rail/shell divider |
| `--side-hover` | `rgba(59, 91, 219, 0.08)` | `rgba(79, 110, 247, 0.08)` | `rgba(148, 163, 184, 0.09)` | Nav item hover fill |
| `--side-active-bg` | `#FFFFFF` | `rgba(79, 110, 247, 0.10)` | `#172336` | Soft tinted active nav pill |
| `--side-active-border` | `#9FB8EC` | `transparent` | `#2B3E5C` | Borderless active pill in Warm |
| `--surface` | `#FFFFFF` | `#FFFFFF` | `#141C2B` | Elevated white cards & modals |
| `--surface-2` | `#EEF3FA` | `#F3F4F8` | `#1A2436` | Inset wells / field cards / search pills |
| `--surface-3` | `#E3EAF6` | `#E8EBF2` | `#222F45` | Nested tracks / divider hover |
| `--border` | `#CBD5E1` | `rgba(30, 41, 59, 0.09)` | `#243247` | Hairline dividers |
| `--border-strong` | `#94A3B8` | `rgba(30, 41, 59, 0.18)` | `#6E819A` | Secondary button / control edges |
| `--accent` / `--accent-fill` | `#3B5BDB` | `#4F6EF7` / `#3B5BDB` | `#60A5FA` / `#3B82F6` | >= 6.2:1 white text contrast on fill |
| `--r` | `12px` | `16px` | `12px` | Warm floating card corners |
| `--panel-border` | `1px solid var(--border)` | `1px solid rgba(30, 41, 59, 0.05)` | `1px solid var(--border)` | Near-borderless card look in Warm |
| `--shadow` | `0 1px 2px rgba(15, 23, 42, 0.05)` | `0 10px 28px -8px rgba(30, 36, 48, 0.08), 0 2px 6px rgba(30, 36, 48, 0.03)` | `0 1px 3px rgba(0, 0, 0, 0.32)` | Soft ambient elevation in Warm |
| `--btn-radius` | `8px` | `999px` | `8px` | Pill CTAs in Warm |
| `--nav-transform` | `uppercase` | `none` | `inherit` | Calmer Title Case nav labels in Warm |
| `--nav-tracking` | `0.02em` | `0` | `inherit` | Tighter readable tracking in Warm |
| `--topbar-bg` | `var(--surface)` | `#FFFFFF` | `var(--surface)` | Clean white header strip in Warm |

### 1.2 Surface & Typography Refinements in Warm

- **Sidebar (`.side` & `.nav`):**
  - Keep fixed `212px` grid track (`reference-ui.spec.ts`), pure `#FFFFFF` surface, soft subtle right edge (`--side-border`).
  - Calmer nav links via `text-transform: var(--nav-transform, uppercase)` and `letter-spacing: var(--nav-tracking, 0.02em)` so `[data-style="warm"]` renders Title Case nav items (`Dashboard`, `Agent CLI`, `Terminal`, `Jobs`, `Evaluate`, ...) matching the Crypto Admin reference while `plain` keeps its existing look.
- **Floating Cards (`.panel`, `.zones > .card`, `.tile`):**
  - Card container uses `border: var(--panel-border)`, `box-shadow: var(--shadow)`, `border-radius: var(--r)`.
  - Pastel status pills (`.badge`, `.pill`): soft tinted backgrounds (`--ok-soft`, `--warn-soft`, `--bad-soft`) with full pill radius (`999px`) and clean weight (`650`) instead of sharp rectangular borders.
- **Headings & Toolbars:**
  - Inside `[data-style="warm"]`, section headers and toolbar filters avoid overly loud uppercase shouting where appropriate, favoring balanced `650` weight headings and pill dropdowns/filters.

---

## 2. Unified Form & Filter System (Cross-Theme)

Inspired by the **Quick Exchange** card and **Recent Activities** toolbar in `media_1794577299266_065ccd4e.jpg`, adapted to `plain`, `warm`, and `dark` using semantic tokens (`--surface-2`, `--surface`, `--border`, `--accent`):

```
+----------------------------------------------------------+
| Title / Modal Header                              [Close]|
| Step Pill Track: (1. Project)  |  (2. Assignment)        |
+----------------------------------------------------------+
| +------------------------------------------------------+ |
| | LABEL (muted 11.5px)          Meta / hint (faint)    | |
| | [ Control / Input / Select (min-h: 40px, r: 10px)  ] | |
| +------------------------------------------------------+ |
| +------------------------+  +--------------------------+ |
| | FIELD A        meta    |  | FIELD B          meta    | |
| | [ Select / Value     ] |  | [ Picker / Value       ] | |
| +------------------------+  +--------------------------+ |
|                                                          |
|          [ Secondary Cancel ]  [ Primary Pill CTA -> ]   |
+----------------------------------------------------------+
```

### 2.1 Shared CSS Primitives (`web/src/styles/workflow.css`)

- **`.field-card`:** Rounded inset group (`background: var(--surface-2)`, `border: 1px solid var(--field-card-border, var(--border))`, `border-radius: 12px`, `padding: 12px 14px`, zero outer heavy shadow so it doesn't trigger card-in-card border clutter; transitions cleanly on `:focus-within` with `--accent` border + soft 3px halo ring).
- **`.field-card-head`:** Flex header inside `.field-card` (`justify-content: space-between; align-items: baseline; gap: 8px; margin-bottom: 6px`), containing label on the left and helper hint/live value on the right.
- **Form Controls (`input, select, textarea` inside `.field`, `.field-card`, `.retry-form`, `.eval-form`):**
  - `min-height: 38px` (modals `40px`), `border-radius: 10px`, `padding: 8px 12px`, crisp `:focus-visible` 2px outline / focus ring without `outline: none` or `transition: all` (`ui_linter.py` compliant).
  - Compact filter controls in headers (`.jobs-head`, `.eval-toolbar`): pill search input (`--surface-2`, `border-radius: 999px` in Warm / `10px` in Plain) + aligned filter selects + primary action pill.
- **`.composer-steps`:** Pill segmented track (`background: var(--surface-2)`, `padding: 4px`, `border-radius: 999px`); active step (`aria-current="step"`) lifts onto `--surface` with subtle shadow.
- **Footer Actions (`.modal-actions`, `.eval-form-actions`, `.retry-actions`):** Clean top separator, generous gap, secondary Ghost/Bordered cancel button + prominent Primary Pill CTA (`--btn-radius`).

### 2.2 Forms Covered

1. **`TaskComposer.tsx` + `ThinkingPicker.tsx` + `ModelPicker.tsx`:**
   - Step track pill (`1. Dự án`, `2. Giao việc`) + `.field-card` blocks for Project/Plan, Agent (+ CLI health & `Kiểm tra agent` row keeping `display: flex` per `composer.spec.ts`), Model/Thinking pickers, Task title, Brief textarea, Check command.
   - `ThinkingPicker` & `ModelPicker` triggers align cleanly (`min-height: 38px`, `border-radius: 10px`), popovers use `border-radius: 14px`, and `.model-search` uses rounded inset pill styling.
2. **`TaskActions.tsx` (`.retry-form` inline in `Jobs`):**
   - Upgrades inline retry box into `.field-card`-styled container with balanced 2-column `.form-row` (Agent / Model + Thinking), prompt note textarea, and `'Chạy lại agent'` pill CTA + `'Hủy'`.
3. **`PriceEditor.tsx` (`Sửa giá model` modal & table row quick prices):**
   - Quick-Exchange-inspired rate cards: top search pill + `'Tạo mới'` + currency rate control; each `.eval-price-row` renders model identity + badge header cleanly above aligned `Input`, `Cache read`, `Output` USD/1M numeric wells (no `<select>` added, keeping exact `aria-label` strings and 375px zero-overflow responsiveness).
4. **`Eval.tsx` (`BenchForm` modal + `.eval-toolbar`):**
   - Filter toolbar adopts pill window buttons (`7 ngày`, `30 ngày`, ...), pill category select, and crisp action pills (`Sửa giá`, `Thêm điểm`).
   - `BenchForm` organizes `Model`, `Benchmark`, `Điểm`, `Nguồn`, `URL`, `Ngày đo` in `.field-card` rows with clear inline alert & `'Lưu điểm'` pill CTA.
5. **`AppearanceMenu.tsx` (`Settings` / `Cài đặt` modal):**
   - Preserves viewport centering and all exact group/button labels (`appearance.spec.ts`), upgrading sections into airy `--surface-2` option cards with subtle mini theme/surface swatches (`White (default)` crisp snow vs `Warm paper` cream+white card preview) and clean segmented pills.
6. **`Jobs.tsx` filter toolbar (`.jobs-head`):**
   - Aligns search input, agent/status filters, and `+ Công việc mới` button with the same toolbar pill vocabulary while preserving `jobs-header-overflow.spec.ts` geometry.

---

## 3. Target Files

- `web/src/styles/reference.css`
- `web/src/styles/reference-dashboard.css`
- `web/src/styles/reference-compare.css`
- `web/src/styles/reference-jobs.css`
- `web/src/styles/workflow.css`
- `web/src/styles/model.css`
- `web/src/components/TaskComposer.tsx`
- `web/src/components/ThinkingPicker.tsx`
- `web/src/components/ModelPicker.tsx`
- `web/src/components/TaskActions.tsx`
- `web/src/ui/AppearanceMenu.tsx`
- `web/src/ui/PriceEditor.tsx`
- `web/src/ui/Eval.tsx`
- `web/src/ui/Jobs.tsx`
- Tests: `test/e2e/appearance.spec.ts` (add warm token/layout coverage) + E2E/Vitest UI form verification.

---

## 4. Verification Plan

1. Run `python C:\Users\diang_w\.gemini\config\skills\web-design-craft\scripts\ui_linter.py web/src` (target craft score >= 90, zero `AI001`/`AI002`/`AI003`/`AI004` issues).
2. Run `npx tsc --noEmit`, `npm run build:web`, `npx vitest run test/web`.
3. Run Playwright E2E suite covering `appearance.spec.ts`, `reference-ui.spec.ts`, `dashboard-layout.spec.ts`, `composer.spec.ts`, `thinking.spec.ts`, `model-select.spec.ts`, `eval.spec.ts`, `eval-entered-price.spec.ts`, `jobs-layout.spec.ts`, `jobs-header-overflow.spec.ts`, `ui.spec.ts` in both Light (Plain & Warm) and Dark across `375`, `768`, `1440`, `1920`.
4. Visually inspect headless screenshots of Warm Dashboard, Settings modal, TaskComposer, Jobs Retry, PriceEditor, and BenchForm via `read_file`.
