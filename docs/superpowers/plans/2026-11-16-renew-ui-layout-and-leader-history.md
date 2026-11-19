# Renew UI Layout Parity & Leader Connection History (`AgentFleetSlint-0.5.1`)

> **Trạng thái:** Đã hoàn thành và kiểm chứng trong [`AgentFleetSlint-0.5.1`](../../releases/slint-0.5.1.md) (`dist/AgentFleetSlint-0.5.1`, 335/335 Rust tests, 39 ảnh PNG kiểm chứng, 7/7 contract tests).

Ngày: 16/11/2026. Mục tiêu:
1. **Sắp xếp lại bố cục toàn bộ Slint UI (`AgentFleetSlint-0.5.1`) tương tự giao diện hiện tại (`AgentFleet-2.7.45`):**
   - Sidebar cố định bên trái (`AF Agent Fleet`, 8 mục điều hướng: `Dashboard`, `Agent CLI`, `Terminal`, `Jobs`, `Evaluate`, `Resources & Usage`, `Connected Tools`, `Leader Guide`; khối **HARDWARE** `CPU`/`RAM App+Agent`/`GPU` + `SLINT · v0.5.1`; thu gọn thành menu/drawer khi `< 960px`).
   - Nút `Settings` góc trên phải mở modal/overlay Cài đặt (`Language EN/VI`, `Show/Hide Hardware`, `Theme Light/Dark/System`, `Surface Plain/Warm paper`, `Text size`, `Motion`, `Font`, `Connection & Diagnostics`).
   - Mở trang **Dashboard** làm mặc định với đủ 3 hàng: 5 thẻ quota tóm tắt ngang → `Today` (6 KPI mini + stacked bar) / `Running` / `Tokens per day (Last 7 days)` bar chart → `Performance · 7 days` / `Recent jobs` / `Needs attention`.
   - Tách riêng trang **Agent CLI** (5 cột thẻ + nút `Check all`, `Details →` mở Catalog/Pin/Hide model), **Connected Tools**, và **Leader Guide** khỏi Settings.
   - Bố cục **Terminal** (Session + Commands sidebar phải), **Jobs** (bảng nhóm theo đợt + filter bar + `+ New job` / `+ New plan` overlay + panel chi tiết bên phải), **Evaluate** (bảng Ranking bên trái + `Benchmarks` & `Speed tok/s` bên phải + modal sửa giá/bench), và **Resources & Usage** (4 KPI cards + biểu đồ ngày + `Split by agent` + `Split by model` + 3 bottom KPI + Hardware diagnostics).
2. **Bổ sung Lịch sử Leader kết nối trong `agent-fleet-core` & trang `Connected Tools`:**
   - Lưu bền ra `connection-history.json` trong `FLEET_DATA_DIR` (giữ nguyên SQLite schema 7 bảng của `contract-v1.json`).
   - Lưu theo từng phiên `(instanceId, toolId, project/cwd, session/idle window)` để giữ đủ **thời gian kết nối & gọi gần nhất**, **leader (`toolName` / `toolId`)**, **PID**, **số request**, và **tên project (`projectName` + `cwd` + `lastCommand`)** kể cả sau khi tắt/mở lại app hoặc mở phiên mới ở cùng project.
   - Route mới: `GET /api/connections/history`, `DELETE /api/connections/history`, bổ sung `projectName` vào `GET /api/connections`.

---

## Phân công theo Wave (Zero-Overlap)

- **Wave 0 (Leader):** Khóa contract `Cargo.toml`/`Cargo.lock` (`0.5.1`), `src/core/mod.rs`, `src/protocol.rs`, `ui/types.slint`.
- **Wave 1A (`Backend Connection History`):** `src/core/observability.rs`, `src/core/http_server.rs`, `src/backend.rs`.
- **Wave 1B (`Slint Shell & Overview Panels`):** `ui/tokens.slint`, `ui/widgets.slint`, `ui/dashboard_panel.slint`, `ui/agents_panel.slint`, `ui/connections_panel.slint`, `ui/guide_panel.slint`.
- **Wave 1C (`Slint Feature Panels & Settings Modal`):** `ui/terminal_panel.slint`, `ui/jobs_panel.slint`, `ui/job_detail.slint`, `ui/eval_panel.slint`, `ui/usage_panel.slint`, `ui/settings_panel.slint`.
- **Wave 2 (`Integration & ViewModel`):** `ui/app.slint`, `src/view_model.rs`, `src/main.rs`.
- **Wave 3 (`Smoke, Visual Review & Packaging 0.5.1`):** `scripts/slint-smoke.mts`, chụp và kiểm tra ảnh 375/768/1440 × Light/Dark, `scripts/slint-preview.ps1 -Action test`, `scripts/package-slint.ps1`, contract tests, `npx tsc --noEmit`, `docs/releases/slint-0.5.1.md`, `graphify update .`.
