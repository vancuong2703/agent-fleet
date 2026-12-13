# Tài liệu Agent Fleet

- [Agent Fleet Slint 0.6.8 — nhúng font Inter/JetBrains Mono (hết chữ rỗ), khung nội dung bo góc, biểu đồ token không nhảy khi rê chuột, Agent CLI hết cuộn](releases/slint-0.6.8.md)
- [Agent Fleet Slint 0.6.7 — gọn bố cục: thẻ Agent CLI không giãn hết chiều cao, tiêu đề trang đồng đều (`page-pad`), thẻ Kết nối giới hạn bề rộng, Dashboard clip góc thẻ](releases/slint-0.6.7.md)
- [Agent Fleet Slint 0.6.6 — đạt độ tương đồng 90%–100% bố cục Desktop 2.7.45 (Cài đặt không cuộn, Agent CLI 5 thẻ đồng đều với DonutGauge 5h/tuần và SVG thật, ToolDetail 2 cột 65/35, Terminal thẻ phóng 5 agent SVG, Jobs nhóm theo đợt kèm dải màu và nhật ký 3 cột, Evaluate bảng 9 cột và biểu đồ tốc độ tok/s, Dashboard 5 ô chỉ số)](releases/slint-0.6.6.md)
- [Agent Fleet Slint 0.6.5 — thiết kế lại UI Cài đặt & thanh tiện ích topbar (viền viên thuốc / tròn / bo vuông hợp lý, nút đóng vector tròn, icon bánh răng sắc nét, bỏ focus ring dính khi click)](releases/slint-0.6.5.md)
- [Agent Fleet Slint 0.6.4 — tái cấu trúc Cargo Workspace 4 crate (`agent-fleet-core`, `fleet-cli`, `fleet-slint-ui`, `agent-fleet-slint`), Slint `export global` state (`ui/state/*.slint`), và Rust vertical slices (`src/pages/*.rs`)](releases/slint-0.6.4.md)
- [Kế hoạch tái cấu trúc mã nguồn Rust + Slint (`native-slint` Workspace, `export global` UI State & Vertical Slices — đã hoàn thành trong `AgentFleetSlint-0.6.4`)](superpowers/plans/2026-11-18-renew-rust-slint-modular-refactor.md)
- [Agent Fleet Slint 0.6.3 — loại bỏ treo khởi động >10 s (`bus.rs` tách nền `/api/tasks/file-counts`, `http_server.rs` `FileCountsCache` 4 worker, `main.rs` tách nền `observability`, `service.rs` song song probe CLI)](releases/slint-0.6.3.md)
- [Agent Fleet Slint 0.6.2 — sửa treo "Đang khởi động lõi..." (`backend.rs` 60 ms TCP probe + poll `server.json` 25 ms), tải song song Dashboard/Usage và stream + cache `observability-run-cache.json`](releases/slint-0.6.2.md)
- [Agent Fleet Slint 0.6.1 — tinh chỉnh Dashboard (bỏ tiêu đề thừa, làm đều các thẻ), làm đều 5 thẻ Agent CLI và sửa bố cục + bộ lọc đợt trang Công việc](releases/slint-0.6.1.md)
- [Agent Fleet Slint 0.6.0 — hoàn thành renew P6 & Gate G3 (di trú/backup/verify/rollback profile, chính sách đóng UI Mode A/B, 6/6 chỉ tiêu §7, clean-room & UIA, soak 2 phút)](releases/slint-0.6.0.md)
- [Kế hoạch renew P6 — Di trú Profile, Chính sách đóng UI Mode A/B & Gate G3 (đã hoàn thành trong `AgentFleetSlint-0.6.0`)](superpowers/plans/2026-11-17-renew-p6-migration-close-policy-g3.md)
- [Agent Fleet Slint 0.5.1 — chuẩn hoá bố cục UI 8 trang giống 2.7.45 & Lịch sử Leader kết nối bền vững (`connection-history.json`)](releases/slint-0.5.1.md)
- [Kế hoạch UI Layout Parity & Leader Connection History (đã hoàn thành trong `AgentFleetSlint-0.5.1`)](superpowers/plans/2026-11-16-renew-ui-layout-and-leader-history.md)
- [Agent Fleet Slint 0.5.0 — hoàn thành renew P5 (6 trang UI Slint, CLI `fleet.exe` thuần Rust, `db_maintenance` / `--repair-db`, `Observability` RAM/CPU/GPU, đối chứng 7/7 `contract-v2.json`)](releases/slint-0.5.0.md)
- [Kế hoạch renew P5 — Hoàn thiện sản phẩm (đã hoàn thành trong `AgentFleetSlint-0.5.0`)](superpowers/plans/2026-11-16-renew-p5-product-completion.md)
- [Agent Fleet Slint 0.4.0 — hoàn thành renew P4 & Gate G2 (runner, 5 agent CLI thật, usage/eval, ConPTY `/ws/pty` & `/ws/terminal`, đối chứng `contract-v2.json` sections 1–6)](releases/slint-0.4.0.md)
- [Kế hoạch renew P4 — Runner và agent thật (đã hoàn thành trong `AgentFleetSlint-0.4.0`)](superpowers/plans/2026-11-16-renew-p4-real-runner-adapters.md)
- [Agent Fleet Slint 0.3.0 — hoàn thành renew P3 lát cắt Rust core đầu tiên (`agent-fleet-core.exe` + đối chứng `contract-v1.json`)](releases/slint-0.3.0.md)
- [Kế hoạch renew P3 — Lát cắt Rust core đầu tiên (đã hoàn thành trong `AgentFleetSlint-0.3.0`)](superpowers/plans/2026-11-15-renew-p3-rust-core-slice.md)
- [Agent Fleet Slint 0.2.0 — hoàn thành renew P2 UI native alpha (Jobs/Composer/Detail/Terminal/Settings + EXE đóng gói)](releases/slint-0.2.0.md)
- [Agent Fleet 2.7.79 — tự làm mới Dashboard sau thay đổi tài khoản AGY và bù log khi WebSocket kết nối lại](releases/2.7.79.md)
- [Agent Fleet 2.7.78 — sửa máy chủ sập vì hết heap: file-counts bỏ qua task mất worktree (đánh dấu một lần, `fleet gc --forget-missing`), log follow đọc từ cuối tệp, `GET /api/tasks/:id` không dựng patch, patch giới hạn 4 MB, heap 512 MB, `errorCategory: server_restart`](releases/2.7.78.md)
- [Agent Fleet 2.7.77 — `agy` (agy..agy5) chạy được lệnh khi giao headless: tiền tố `Set-Location` về worktree, nhóm lệnh an toàn mặc định cho `check-only`, lệnh bị từ chối thành `command_denied` và tự tiếp tục phiên, `fleet probe --check`, `fleet sync` bỏ qua plan hỏng](releases/2.7.77.md)
- [Agent Fleet 2.7.76 — tự dọn task đã merge ngoài Fleet (`fleet sync`), gỡ worktree an toàn (`fleet gc` & `removeWorktree` đường dẫn dài), mặc định `agy` `check-only`, cấu hình `worktreeRoot`, và lệnh `fleet probe`](releases/2.7.76.md)
- [Kế hoạch Fleet Hardening 2.7.76 (đã triển khai)](2026-11-27-fleet-hardening.md) · [Góp ý Fleet N1e (mục 3.1–3.6 đã triển khai trong 2.7.76)](fleet-feedback.md)
- [Agent Fleet 2.7.75 — đóng gói trình cài đặt Windows gốc `AntiCliTool-Setup-2.7.75.exe` & `Uninstall.exe` cho **ANTI CLI TOOL**, tối ưu khởi động `ReadyToRun` + pre-warm WebView2, đơn thể qua named pipe và icon đa kích thước](releases/2.7.75.md)
- [Agent Fleet 2.7.74 — tự động nhận diện lỗi hết chỗ AGY `503` (`capacity`), tự thử lại an toàn (`waiting_capacity` / `"Chờ chỗ"` `2/5/10` phút + jitter), giãn khởi chạy theo model (`15s` / `2m` cooldown), loại trừ khỏi `stats`/`eval`, hỗ trợ CLI & Web](releases/2.7.74.md)
- [Agent Fleet 2.7.73 — sửa `AgyBridge` gửi tham số qua khung stdin nhị phân để vượt giới hạn 1.024 ký tự của `CreateProcessWithLogonW` khi brief dài trên `agy2`/`agy3`/`agy4`, kèm `AgyBridge.Tests` tự kiểm](releases/2.7.73.md)
- [Agent Fleet 2.7.72 — lịch sử kết nối leader bền vững (`connection-history.json`, đồng bộ `AgentFleetSlint-0.5.1`) và thống kê chi tiết theo ngày trên cả Công cụ kết nối lẫn Tài nguyên & sử dụng](releases/2.7.72.md)
- [Agent Fleet 2.7.71 — thiết kế lại toàn bộ huy hiệu gói (`ULTRA`, `ULTRA X5`, `ULTRA X20`, `PRO`, `PLUS`, `PRO TRIAL`, `FREE`, `BYOK`) kèm đồng bộ `planTier` từ `ANTI CLI TOOL`, và đóng cửa sổ ứng dụng tức thì không nháy `"Đang kết nối lại…"`](releases/2.7.71.md)
- [Agent Fleet 2.7.70 — tối ưu giảm RAM bản Desktop WebView2 (giới hạn tiến trình renderer & V8 heap WebView2/Node, chế độ `/api/observability?lite=1` 5s, lazy-load Agent CLI/Terminal, bỏ `backdrop-filter` trên `.topbar`, bật `System.GC.ConserveMemory` & đo `PrivateWorkingSetSize`)](releases/2.7.70.md)
- [Agent Fleet 2.7.69 — cải tiến toàn bộ giao diện Web/Desktop sang phong cách **Zinc Cockpit** (`ANTI CLI TOOL` / Linear / Vercel: dark `#09090b`, light `#fafafa`/`#f4f4f5`, top bevel vật lý, CTA đơn sắc, DWM caption native, đạt `100/100` `ui_linter.py` và 62/62 Playwright E2E)](releases/2.7.69.md)
- [Agent Fleet 2.7.68 — đổi tên hiển thị ứng dụng quản lý AGY sang `ANTI CLI TOOL` ([MainForm.cs](../../tools/AgyAccountManager/MainForm.cs), [index.html](../../tools/AgyAccountManager/ui/index.html), [AgyAccountManager.csproj](../../tools/AgyAccountManager/AgyAccountManager.csproj))](releases/2.7.68.md)
- [Agent Fleet 2.7.67 — hỗ trợ 5 bậc gói tài khoản (`Free`, `Plus`, `Pro`, `Ultra x5`, `Ultra x20`) trên `AgyAccountManager.exe` kèm tự nhận diện `Pro` / `Ultra` từ `/usage` JSON và badge 1-click chọn/lưu bền trong `accounts.json`](releases/2.7.67.md)
- [Agent Fleet 2.7.66 — lưu cache trạng thái quota & thời điểm kiểm tra gần nhất vào `quota-cache.json` để khôi phục ngay khi mở lại `AgyAccountManager.exe`, hiển thị mốc thời gian (`vừa xong`, `Np trước`) trên cả Lưới và Bảng](releases/2.7.66.md)
- [Agent Fleet 2.7.65 — hiển thị nhóm `Gemini 4 Argon` (hạn mức tuần) cho tài khoản Pro trên `AgyAccountManager.exe`, bổ sung cột `4 Argon (Tuần)` ở chế độ Bảng và căn thẳng hàng thanh quota/phần trăm](releases/2.7.65.md)
- [Agent Fleet 2.7.64 — thiết kế lại hoàn toàn `AgyAccountManager.exe` sang **WebView2 Dark Cockpit** (`ui/index.html`, `styles.css`, `app.js`, có chuyển Sáng/Tối, Lưới 3 cột / Bảng, ma trận Gemini + Claude & GPT kèm giờ hồi, modal OAuth/Hướng dẫn tích hợp, đạt 100/100 `ui_linter.py`)](releases/2.7.64.md)
- [Agent Fleet 2.7.63 — hiển thị thời gian hồi quota (đếm ngược + giờ cục bộ) và tooltip chi tiết từng nhóm model trên `AgyAccountManager`, kèm sửa scale DPI kích thước cửa sổ](releases/2.7.63.md)
- [Agent Fleet 2.7.62 — sửa lỗi đứt viền focus trên ô nhập, thay ComboBox cổ điển bằng `RoundedCombo` tự vẽ (popup căn khít bề rộng, không tràn nút) và chặn tự nhảy focus sau khi bấm Lưu trên `AgyAccountManager`](releases/2.7.62.md)
- [Agent Fleet 2.7.61 — bố cục gọn 2 cột × 3 hàng hiển thị trọn 6+ tài khoản trên 1 màn hình `AgyAccountManager`, thẻ Mở nhanh 1 hàng và sửa lỗi vẽ `ComboBox` khi phóng to](releases/2.7.61.md)
- [Agent Fleet 2.7.60 — tối ưu FPS & sửa lỗi lưu tàn ảnh khi cuộn trên `AgyAccountManager` (cache nền/khung thẻ, `ExcludeClip` bóng đổ, gộp vẽ `AccountCard` giảm HWND, `CardScrollPanel` không `ScrollWindowEx`)](releases/2.7.60.md)
- [Agent Fleet 2.7.59 — hộp đăng nhập Google của AgyAccountManager theo giao diện mới: thanh 3 bước, thẻ link và thẻ mã xác thực](releases/2.7.59.md)
- [Agent Fleet 2.7.58 — AgyAccountManager theo mockup: icon Fluent, icon ứng dụng, avatar, thẻ có bóng, quota chia đôi, thanh trạng thái trong thẻ Mở nhanh](releases/2.7.58.md)
- [Agent Fleet 2.7.57 — AgyAccountManager vẽ sắc nét theo note thiết kế: chip viên thuốc chuẩn, font Segoe UI Variable, PerMonitorV2](releases/2.7.57.md)
- [Ghi chú thiết kế UI cho AgyAccountManager và các công cụ WinForms nhỏ (token, font, nút, chip, ô nhập, kỹ thuật vẽ sắc nét)](design/agy-account-manager-ui.md)
- [Agent Fleet 2.7.56 — AgyAccountManager giao diện sáng bo tròn, stepper 3 bước, thanh quota và hộp "Hướng dẫn cho agent" để gọi `agy2` không qua Fleet](releases/2.7.56.md)
- [Agent Fleet 2.7.55 — `agy2` mở TUI trong CMD không còn lỗi font khung (chuyển console sang UTF-8)](releases/2.7.55.md)
- [Agent Fleet 2.7.54 — hộp đăng nhập AGY phụ tự xác nhận thành công bằng `/usage` thay vì đứng yên sau khi gửi mã](releases/2.7.54.md)
- [Agent Fleet 2.7.53 — sửa script tạo user AGY phụ lỗi khi user đã tồn tại (`Set-LocalUser -AccountNeverExpires`) và hiện lý do lỗi](releases/2.7.53.md)
- [Agent Fleet 2.7.52 — sửa lỗi mật khẩu user AGY phụ lệch với secret DPAPI (lỗi 1326) và báo lỗi đăng nhập Windows rõ ràng trong `AgyBridge`](releases/2.7.52.md)
- [Agent Fleet 2.7.51 — vá lỗi `VerifyShimWithVersionCheck` khi cài shim AGY, đóng ConPTY worker mồ côi khi mất stdin và dừng sớm probe khi chưa đăng nhập](releases/2.7.51.md)
- [Agent Fleet 2.7.50 — đa tài khoản AGY qua `AgyAccountManager.exe` & `AgyBridge.exe` (`agy2.exe`), chọn tài khoản tường minh trên Fleet](releases/2.7.50.md)
- [Agent Fleet 2.7.49 — check AGY kiểu lai Anti 2.0 (Warm Hidden ConPTY Worker ~420 ms, bỏ nháy `cmd`/`conhost`, JSON `remaining_fraction` 6 chữ số thập phân, cache `--version`/`models` theo binary stat, gói `Google AI Ultra` / `ULTRA` và model đang chọn)](releases/2.7.49.md)
- [Agent Fleet 2.7.48 — tăng tốc khởi động Node server, Desktop host WebView2 và hydrate Dashboard trên hồ sơ lớn (`observability-node-run-cache.json`, `file-counts-node-cache.json`, đọc log 1 lượt, tách `/api/status` & `sessionSummary`, dời startup CLI check)](releases/2.7.48.md)
- [Agent Fleet 2.7.47 — quy đổi `% quota → token` (từ mẫu đầu tiên), cải thiện check quota/gói, token theo phiên hoạt động, lệnh `fleet status`/`fleet models` & tự kiểm tra khi khởi động](releases/2.7.47.md)
- [Thiết kế: Đa tài khoản AGY qua công cụ quản lý riêng `AgyAccountManager` & chọn tài khoản tường minh trên Fleet (đã hoàn thành trong `2.7.50`)](superpowers/specs/2026-11-22-agy-multi-account-tool-design.md)
- [Thiết kế: Quy đổi `% quota → token`, token phiên hoạt động, lệnh trạng thái leader & check lúc khởi động (đã hoàn thành trong `2.7.47`)](superpowers/specs/2026-11-22-quota-token-status-startup-design.md)
- [Agent Fleet 2.7.46 — chọn model nhập tay trong Composer/Retry khi model chưa có trong danh sách, tránh rơi về model mặc định](releases/2.7.46.md)
- [Agent Fleet 2.7.45 — sửa lỗi Qoder CLI rơi về auto khi gọi --model Qwen4-Max-Preview, phát hiện sớm / retry & cảnh báo lệch model](releases/2.7.45.md)
- [Agent Fleet 2.7.44 — hoàn thành renew P1 (Gate G1): ConPTY / JobGuard, TermSession, DSH Bridge & Slint 0.1.2](releases/2.7.44.md)
- [Agent Fleet 2.7.43 — sửa lỗi sandbox DSH, --approval-policy never mặc định an toàn và tùy chọn tắt sandbox per-task](releases/2.7.43.md)
- [Agent Fleet 2.7.42 — sửa lỗi sandbox DSH windows-acl, nhận fallback "auto" của Qoder và in warning trong fleet log](releases/2.7.42.md)
- [Agent Fleet 2.7.41 — sửa 13 lỗi vận hành thật từ báo cáo 2026-11-14 (worktree, sandbox, timeout, quota, sticky port, CLI/UI)](releases/2.7.41.md)
- [Agent Fleet 2.7.40 — renew P0-A, hợp đồng Node/Slint và phối hợp DeepSeek Harness](releases/2.7.40.md)
- [Sổ triển khai renew theo từng đợt](renew/README.md)

- [Agent Fleet 2.7.39 — sửa Qoder từ chối task khi chọn thinking](releases/2.7.39.md)

- [Kế hoạch renew Agent Fleet bằng Rust + Slint — đã xong P0-A, P0-B, P1 (Gate G1), P2 (`AgentFleetSlint-0.2.0`), P3 (`AgentFleetSlint-0.3.0`), P4 / Gate G2 (`AgentFleetSlint-0.4.0`), P5 (`AgentFleetSlint-0.5.0`), P5.1 (`AgentFleetSlint-0.5.1`) và P6 / Gate G3 (`AgentFleetSlint-0.6.0`); còn tuỳ chọn soak 8h & cutover chờ xác nhận người dùng](superpowers/plans/2026-11-14-agent-fleet-renew-rust-slint.md)

- [Agent Fleet 2.7.38 — thinking Qoder/DSH theo đúng model](releases/2.7.38.md)

- [Agent Fleet 2.7.37 — Rust + Slint preview](releases/2.7.37.md)
- [Kế hoạch Rust + Slint preview](superpowers/plans/2026-11-14-rust-slint-preview.md)
- [Chạy prototype Rust + Slint](../native-slint/README.md)

- [Agent Fleet 2.7.36 — tương thích DSH rc.2, quyền đọc repo AGY và cache npm Codex](releases/2.7.36.md)

- [Agent Fleet 2.7.35 — giao diện Giấy ấm (Warm paper) & chuẩn hoá form/modal](releases/2.7.35.md)
- [Đặc tả giao diện Giấy ấm & chuẩn hoá form (2026-11-13)](superpowers/specs/2026-11-13-warm-ui-forms-design.md)
- [Kế hoạch triển khai giao diện Giấy ấm & form (2026-11-13)](superpowers/plans/2026-11-13-warm-ui-forms.md)
- [Agent Fleet 2.7.34 — thanh cuộn sát viền, không mũi tên, chỉ hiện khi cuộn](releases/2.7.34.md)
- [Kế hoạch scrollbar sát viền](superpowers/plans/2026-11-13-scrollbar-edge-autohide.md)

- [Agent Fleet 2.7.33 — thinking theo job, quota Codex qua RPC, nạp trang/tokenizer khi cần và giảm RAM đọc log](releases/2.7.33.md)
- [Kế hoạch thinking, startup và RAM — đã triển khai trong 2.7.33](superpowers/plans/2026-11-13-thinking-startup-memory.md)

- [Agent Fleet 2.7.32 — sửa parser báo cáo AGY, giữ đủ quota và credits 0](releases/2.7.32.md)

- [Agent Fleet 2.7.31 — check AGY không dùng PTY, báo cáo print và dừng sớm khi cần đăng nhập](releases/2.7.31.md)
- [Kế hoạch check AGY nhanh — đã triển khai](superpowers/plans/2026-11-13-agy-fast-status.md)

- [Agent Fleet 2.7.30 — bỏ console chớp khi check AGY, dọn tiến trình con OpenCode](releases/2.7.30.md)
- [Kế hoạch vòng đời tiến trình CLI — đã triển khai](superpowers/plans/2026-11-13-cli-process-lifecycle.md)

- [Agent Fleet 2.7.29 — tích hợp DSH Chat, chọn model theo lượt và mở terminal](releases/2.7.29.md)

- [Agent Fleet 2.7.28 — Bảng giá & đánh giá model gộp theo tên model (không phân biệt nguồn), điểm /100, token, tổng tiền và ánh xạ model chưa nhận diện](releases/2.7.28.md)

- [Agent Fleet 2.7.27 — DSH Chat: logo cá voi theo ảnh tham chiếu](releases/2.7.27.md)

- [DSH Chat 0.2.0: pixel home, model picker, command palette và chế độ run — 2.7.26](releases/2.7.26.md)

- [Lệnh dsh mở terminal chat, giữ subcommand DSH gốc — 2.7.25](releases/2.7.25.md)

- [Thay đổi tự động đóng accordion, khung shell liền mạch kiểu ChatGPT & nút đóng Cài đặt — 2.7.24](releases/2.7.24.md)
- [DSH Chat 0.1.0: CLI chat/code, native runtime DSH — 2.7.23](releases/2.7.23.md)
- [Hướng dẫn DSH Chat](../plugins/dsh-chat/README.md) · [Plan đã triển khai bản đầu](superpowers/plans/2026-11-13-dsh-terminal-chat.md)

- [Bắt đầu và tiếp nhận dự án](../START_HERE.md)
- [Cài đặt, cấu hình và phát triển](../README.md)
- [Ứng dụng Windows và đóng gói EXE](../desktop/README.md)
- [Khoá cuộn trang đầu (Dashboard), thanh cuộn mảnh tự ẩn và khử khoảng trống dưới biểu đồ — 2.7.22](releases/2.7.22.md)
- [Nút Cài đặt xoay mở Modal giữa màn hình, tối ưu UI/UX 1920×1010 toàn app, Resources & Đánh giá — 2.7.21](releases/2.7.21.md)
- [Usage gọn ở 1920×1010, Input tách Cache, sửa lịch sử token và điểm review rõ nghĩa — 2.7.20](releases/2.7.20.md)
- [Kế hoạch Usage gọn và sửa Input/Cache — đã triển khai, đóng gói trong 2.7.20](superpowers/plans/2026-11-13-usage-compact-input.md)
- [Sửa nhập giá nhưng vẫn hiện 0: ưu tiên đơn giá, bỏ Free/Included, báo chi phí chưa đầy đủ — 2.7.19](releases/2.7.19.md)
- [Usage IN/Cache/OUT, chi phí theo giá thị trường USD/VND và workspace có tìm kiếm — 2.7.18](releases/2.7.18.md)
- [Kế hoạch Usage và workspace — đã triển khai, đóng gói trong 2.7.18](superpowers/plans/2026-11-13-usage-market-cost-workspace.md)
- [Đặc tả Calm UI — 06/11/2026 (đã triển khai một phần trong 2.7.0–2.7.4; còn lệch bảng màu, T2 và T6)](superpowers/plans/2026-11-06-calm-ui-ux-motion.md)
- [Dữ liệu model & token — phần 1: thiết kế](superpowers/specs/2026-11-09-model-token-data-design.md) và [kế hoạch](superpowers/plans/2026-11-09-model-token-data.md) — đã triển khai trong 2.7.7, phần 2–5 chưa làm
- [Codex: đủ danh sách model từ models_cache.json, run không --model ghi model mặc định, hàng job hiện model trước — 2.7.17](releases/2.7.17.md)
- [tok/s dễ đọc, form nhập giá theo model/key, Jobs nhóm theo đợt, RAM App/Agent và dọn tiến trình opencode — 2.7.16](releases/2.7.16.md)
- [Đánh giá model, review của leader, tok/s, bảng giá chính hãng và timeout 60 phút — 2.7.15](releases/2.7.15.md)
- [Kế hoạch 2.7.15 — đã triển khai phần cốt lõi; còn hai mục tùy chọn](superpowers/plans/2026-11-11-eval-speed-cost.md)
- [Kế hoạch 2.7.16 — tok/s, form nhập giá, nhóm Jobs theo đợt, RAM nhàn rỗi — đã triển khai](superpowers/plans/2026-11-12-eval-prices-jobs-groups-ram.md)
- [Dashboard nhiều thông tin (Hôm nay, Đang chạy, Hiệu suất 7 ngày, Việc gần đây, Cần chú ý), thời gian dạng phút, cột Tệp không cắt, header chi tiết agent 2.7.14](releases/2.7.14.md)
- [Trang Agent CLI, Dashboard tổng quan hạn mức, Jobs có thời gian và số file, logo OpenCode, token của dsh 2.7.13](releases/2.7.13.md)
- [Agent DeepSeek Harness, logo Claude, Changes hiện file binary và giữ danh sách file sau merge 2.7.12](releases/2.7.12.md)
- [Feedback lượt chạy 11/11/2026 trên 2.7.11: 10 vấn đề (Qoder model, timeout 30 phút, agy quyền đọc…) + yêu cầu UI Jobs (thời gian, số file realtime) + Changes `+0 -0`/mất file sau merge — mục 9 và 12 đã làm trong 2.7.12, mục 11 trong 2.7.13, còn lại chưa sửa](reviews/2026-11-11-feedback-2.7.11-slime-run.md)
- [Task Fleet không bật MCP của Qoder và OpenCode, giảm RAM 2.7.11](releases/2.7.11.md)
- [Bảng quản lý model không bóp tên, cột Nguồn thẳng hàng 2.7.10](releases/2.7.10.md)
- [Trạng thái Chờ duyệt, bảng Jobs gọn, sửa dữ liệu token Qoder/OpenCode 2.7.9](releases/2.7.9.md)
- [Codex có mạng trong sandbox 2.7.8](releases/2.7.8.md)
- [Chọn model khi tạo job, thống kê token theo model, chi phí / 1M token 2.7.7](releases/2.7.7.md)
- [Đồng bộ nền và khoảng cách Jobs khi thu nhỏ cửa sổ 2.7.6](releases/2.7.6.md)
- [Sửa header Jobs và card Dashboard tràn/chồng ở cửa sổ thấp, hẹp 2.7.5](releases/2.7.5.md)
- [Căn giữa icon Check và đổi viền chạy sang xám trong 2.7.4](releases/2.7.4.md)
- [Sửa viền SVG xanh chạy dọc mép viên thuốc nút Check & giữ hiệu ứng khi Reduced Motion 2.7.3](releases/2.7.3.md)
- [Viền xanh chạy quanh nút Check khi đang kiểm tra 2.7.2](releases/2.7.2.md)
- [Căn chỉnh chân cột biểu đồ token và đường chuẩn baseline 2.7.1](releases/2.7.1.md)
- [Calm UI, biểu đồ token 7 ngày, diện mạo và thu gọn diff 2.7.0](releases/2.7.0.md)
- [Kéo dãn Terminal và Jobs, sửa Esc ô lệnh nhanh 2.6.1](releases/2.6.1.md)
- [Sửa kết nối, khôi phục database, bố cục Jobs 2.6](releases/2.6.0.md)
- [Xây lại UI OpenCode, sao chép hướng dẫn leader 2.5](releases/2.5.0.md)
- [Review bản demo OpenCode trước tích hợp](reviews/editorial-demo-review-2.md)
- [Dashboard v3 và nền tảng giao diện 2.3](releases/2.3.0.md)
- [Terminal riêng, cuộn chuột và quota AGY 2.2](releases/2.2.0.md)
- [Bản vá CLI và kiểm tra trạng thái 2.1.1](releases/2.1.1.md)
- [Ghi chú desktop 2.1](releases/2.1.0.md)
- [Phân công DeepSeek-Flash, Qwen3.8-Flash và OpenCode](upgrade-2.1-plan.md)
- [Kế hoạch desktop 2.0](desktop-upgrade-plan.md)
- [Ghi chú desktop 2.0](releases/2.0.0.md)
- [Hướng dẫn leader](leader-guide.md)
- [Ghi chú phiên bản 1.1.0](releases/1.1.0.md)
- [Thiết kế ban đầu](superpowers/specs/2026-11-02-agent-fleet-design.md)
- [Kế hoạch triển khai ban đầu](superpowers/plans/2026-11-02-agent-fleet.md)
- [Bằng chứng bàn giao](handoff/)

## Sắp xếp thư mục ngày 03/11/2026

Thư mục làm việc chính là `C:\Qoder\agent-fleet-upgrade`. Chạy cài đặt,
phát triển, build và kiểm thử từ đây. Các thư mục `cli/`, `server/`, `shared/`,
`web/`, `test/` giữ vị trí hiện tại để các import, CLI và cấu hình build dùng
cùng một bộ mã nguồn.

Bản dự án lồng `agent-fleet/` đã được đối chiếu SHA-256: cả 93 tệp mã nguồn,
cấu hình và tài liệu đều giống bản ở gốc. Bản này được chuyển nguyên phần còn
lại vào `.tmp/archive/agent-fleet/`, bao gồm Git riêng, `web/dist/` và kết quả
E2E cũ. `node_modules/` của bản lồng được chuyển lên gốc; hai bản dùng cùng
`package.json` và `package-lock.json`. Bản lưu là dữ liệu cục bộ được Git bỏ qua.

Ghi chú nâng cấp chuyển từ `UPDATE_FLEET.md` sang `docs/releases/1.1.0.md`.
Bằng chứng bàn giao chuyển từ `handoff/` sang `docs/handoff/`; nội dung manifest,
log và ảnh lịch sử được giữ nguyên. Đường dẫn trong `source-manifest.json` mô
tả cấu trúc tại thời điểm bàn giao, trước lần sắp xếp này.

Để hoàn tác việc lưu bản lồng, chuyển `node_modules/` từ gốc về
`.tmp/archive/agent-fleet/node_modules/`, rồi chuyển `.tmp/archive/agent-fleet/`
về `agent-fleet/`. Chỉ thực hiện khi không có tiến trình đang dùng các thư mục
này và đích di chuyển chưa tồn tại.

## Kiểm tra sau khi sắp xếp

- `npm ls --depth=0`: đủ dependency, không có lỗi sau khi chuyển lên gốc.
- `npx --no-install tsc --noEmit`: PASS.
- `npm run build:web`: PASS, tạo bản build tại `web/dist/`.
- `npm test`: **319/319 PASS**, 16 tệp test.
- `npm run test:e2e`: **5/5 PASS**, dùng agent giả và dữ liệu tạm riêng.
- Đối chiếu lại **81 tệp mã nguồn và kiểm thử** với bản lưu: không đổi nội dung.
- Kiểm tra **19 liên kết tài liệu nội bộ**: tất cả đích đều tồn tại.
- `git diff --check`: PASS; bản lưu, dependency và bản build được Git bỏ qua.

Lần chạy unit test đầu trong sandbox không ghi được `.git/config` của repo
tạm. Sau khi chạy lại với quyền cho phép tạo repo Git tạm, toàn bộ test đạt.
