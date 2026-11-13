# Agent Fleet 2.7.18 — Usage IN / Cache / OUT, market cost and workspace picker

**Trạng thái: ĐÃ TRIỂN KHAI VÀ ĐÓNG GÓI — [2.7.18](../../releases/2.7.18.md), 13/11/2026.** Người dùng yêu cầu lập plan, phân công và thực hiện qua Fleet đang mở. Leader tự tích hợp, kiểm thử và đóng gói bản desktop.

## Phạm vi đã chốt

- Dashboard giữ số tổng token. Trang Resources & usage tách IN, Cache, OUT ở KPI, biểu đồ theo ngày, bảng theo agent và model. IN bao gồm Cache; không cộng Cache lần hai. Tooltip/ghi chú giải thích rõ.
- Thêm thẻ tổng chi phí theo giá thị trường, gồm cả key free/gói trọn. Đây là dự trù nếu phải mua API, không phải số tiền thực trả. Không ghi đè `run.costUsd` hay lịch sử thanh toán.
- Giá lấy từ bảng giá hiện có (kể cả override người dùng). Resolve alias và chuỗi `equivalentOf`, dùng giá model tương đương cho route free. Không tự đoán model/giá; thiếu dữ liệu giữ null, hiện coverage và phần chưa định giá.
- Công thức USD: `((input-cached)*inputPrice + cached*cachePrice + output*outputPrice)/1e6`. Thiếu cache chỉ tính được khi hai giá input bằng nhau hoặc input bằng 0. Không cộng reasoning thêm vào output.
- EN hiển thị USD, VI hiển thị VND. Tham chiếu Vietcombank bán ra **25.870 VND/USD**, XML đọc ngày 13/11/2026 lúc 08:03:39. Có nguồn/ngày, cho sửa tỷ giá dương hữu hạn và nhớ lựa chọn; đây là snapshot, không quảng cáo tỷ giá realtime. Lưu USD gốc, chỉ quy đổi khi trình bày.
- Dropdown Terminal workspace thay bằng hộp chọn tìm kiếm theo tên/đường dẫn, có mục workspace công cụ, tên plan + repo, dấu chọn, danh sách cuộn giới hạn; keyboard/focus/Escape/click ngoài đầy đủ. Giữ nguyên semantics `workspace` / `plan:<id>` và API launch.
- Không thêm package, không đổi công nghệ, không sửa dữ liệu hồ sơ đang dùng, không restart app hiện tại.

## Hợp đồng trước phân công

`shared/usage-report.ts` được leader commit trước khi chạy song song. Endpoint mới `GET /api/usage-report?days=7`, days nguyên 1..365. Calendar local day dùng cùng `usageDay`; gồm hôm nay và days-1 ngày trước, bỏ dữ liệu tương lai. Daily đủ khoảng ngày, ngày không có dữ liệu trả token/cost null. `run_model_usage` ưu tiên; run totals chỉ fallback khi run hoàn toàn chưa có model usage, kể cả các dòng usage nằm ngoài range. Run fallback lấy ngày endedAt ?? startedAt, bỏ run chưa có timestamp. Không query/join review/benchmark gây nhân bản token. `runs` đếm distinct run. `cost.pricedEntries/totalEntries` đếm entry model/run trong phạm vi (không đếm ngày trống). Tổng tiền có thể là tổng phần đã biết nhưng UI phải ghi chưa đầy đủ.

## Phân công (không sửa trùng file)

- [x] T1 Backend — Codex: `server/usage-report.ts`, `server/usage-report-api.ts`, đăng ký trong `server/api.ts`, helper giá thị trường trong `shared/eval.ts` nếu cần; test `test/server/usage-report*.test.ts`, `test/shared/usage-market-cost.test.ts`. Giữ semantics giá thực trả của Đánh giá. API auth cùng router, validate days, malformed pricing báo lỗi. Test nhiều model/alias/free/equivalent chain/unknown/zero/partial cache/time range/fallback không cộng trùng/coverage. Không sửa hợp đồng đã chốt hay frontend.
- [x] T2 Usage UI — OpenCode: `web/src/ui/Resources.tsx`, `web/src/api.ts` (typed method `usageReport(days: number): Promise<UsageReport>`), mới `web/src/ui/usage-report.ts` (fetch hook + format/currency nếu cần), `web/src/styles/usage-report.css` và import riêng trong Resources; tests mới `test/web/usage-report.test.ts`, `test/e2e/usage-report.spec.ts`, fixture riêng `test/e2e/usage-report-fixture.ts`. Dùng đúng hợp đồng, loading/error/retry/empty, stale response guard, refresh theo ngày và khi run/modelUsage thay đổi. KPI IN Cache OUT + market cost; biểu đồ có 3 series phân biệt cache subset; theo agent/model cùng range; hiển thị model đã dùng, không lấy current model để gán lịch sử. EN USD/VI VND, coverage, tỷ giá sửa được lưu localStorage, nguồn/ngày mặc định rõ. Giữ phần hardware/Qoder credit; không thay Dashboard. Test currency/free priced fixture/unknown/range/keyboard và screenshots 375/768/1440 × sáng/tối; port E2E riêng 4622.
- [x] T3 Workspace picker — Qoder: `web/src/ui/Terminal.tsx`, mới `web/src/ui/WorkspacePicker.tsx`, mới `web/src/styles/workspace-picker.css` import riêng, tests mới `test/e2e/workspace-picker.spec.ts` và helper/unit riêng nếu cần. Không sửa `Workspace.tsx` (vỏ app) hoặc shared CSS khác. Dùng icon sẵn có, đầy đủ EN/VI, tên dài không tràn, nhóm/sắp xếp hợp lý, search theo tên/repo, không kết hợp các plan cùng repo vì launch giữ planId. Role combobox/listbox/option, arrows/Home/End/Enter/Escape, focus trở lại trigger khi chọn/đóng, no results và current selection. Không mở terminal thật trong test, stub launch. Chụp 375/768/1440 × sáng/tối; port E2E riêng 4623.
- [x] Leader: review toàn diff, kiểm tra hợp đồng/coverage/cache, gỡ junction node_modules trước merge, chấm điểm `fleet review`, chạy kiểm tra tích hợp, cập nhật docs/version, đóng gói 2.7.18.

## Quy tắc cho mỗi agent

Đọc `AGENTS.md`, playbook trước; chỉ sửa phạm vi task. Worktree không có node_modules: tự tạo junction tới `C:\TOOL\agent-fleet-upgrade\node_modules` bằng `New-Item -ItemType Junction`. **Không xoá junction hoặc chạy recursive delete**; leader gỡ trước merge. Không commit/bump/package/push, không sửa hồ sơ thật, không in token/API key. Viết regression tests phù hợp, chạy `npx tsc --noEmit` + unit liên quan; UI chạy E2E liên quan với cổng riêng. Không nới assertion không liên quan để qua test. Nếu Git/sandbox/loopback chặn thì ghi nguyên lỗi và tiếp tục phần độc lập. Báo files, commands + counts, hạn chế; leader kiểm chứng độc lập.

## Nghiệm thu và phát hành

- [x] `npx tsc --noEmit`, `npx vitest run`.
- [x] `npm run test:e2e`; ghi rõ baseline 2 lỗi donut Dashboard nếu còn tái hiện, không lén sửa ngoài scope.
- [x] Kiểm tra UI thật bằng Playwright; console/network, no horizontal overflow, 375/768/1440 hai theme, picker và currency EN/VI.
- [x] Bump tất cả file theo `test/release.test.ts`, release note và docs/README, trạng thái plan.
- [x] Leader chạy `powershell -ExecutionPolicy Bypass -File scripts/package-desktop.ps1 -OutputName AgentFleet-2.7.18`.
- [x] Sau package chỉ chạy `npx vitest run test/release.test.ts` và `npx tsc --noEmit`.

## Bằng chứng / giới hạn

Fleet `p-nukuvt`: T1 `t-8h43kc` (Codex), T2 `t-3e73wo` (OpenCode), T3 `t-3q6h94` (Qoder), cả ba đã review và merge. Leader sửa export, FX, fixture free và bộ lọc WebSocket `modelUsage`; regression fail trước/pass sau. Unit/integration 1186/1186 pass (83 file), TypeScript pass; full E2E 275 pass và đúng 2 lỗi donut baseline đã ghi nhận. QA 375/768/1440 hai theme cho Usage/workspace: không lỗi console/network, không tràn ngang; ảnh/report ở `.tmp/usage-qa/final/`. Đóng gói thành công: portable 152,215 MiB, ZIP 86.808.811 byte; sau package release test 4/4 và TypeScript pass. Chưa smoke EXE native hoặc job CLI thật. Xem release note để biết lệnh và giới hạn. Tỷ giá là tham chiếu có ngày; ước tính chưa bao gồm thuế, phí công cụ, cache write hay phụ phí context dài. Giá chưa biết không được chuyển thành 0.
