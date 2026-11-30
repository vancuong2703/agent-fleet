# Hướng dẫn cho agent

- Đọc `docs/codex-debug-playbook.md` trước khi làm task; tuân theo checklist ở mục 7.
- Cách gọi/cấu hình các CLI agent (Codex, Qoder, AGY, OpenCode + DeepSeek 1017): `docs/agent-cli-guide.md`.
- **Model mặc định của Qoder (`qodercli`):** dùng **`DeepSeek-Flash`** cho mọi lượt chạy (khớp `extraArgs: ["--model", "DeepSeek-Flash"]` trong cấu hình Fleet và truyền rõ `--model DeepSeek-Flash` khi giao qua `fleet`), trừ khi người dùng yêu cầu model khác.
- Kế hoạch/đặc tả UI hiện tại: `docs/superpowers/plans/2026-11-06-calm-ui-ux-motion.md` — **đã triển khai một phần** trong 2.7.0–2.7.4 (bảng màu §2.2 không được dùng, T2 thiếu báo lỗi khi lưu, T6 thiếu dấu tích success; xem bảng trạng thái trong plan và `docs/releases/2.7.0.md`). Phần 1 dữ liệu model & token: `docs/superpowers/plans/2026-11-09-model-token-data.md` — **đã triển khai** trong 2.7.7; phần 2–5 chưa làm. Kế hoạch Dashboard v3 cũ: `docs/dashboard-v3-plan.md`; mockup lịch sử: `docs/mockups/dashboard-v3.html`.
- **Đã triển khai phần cốt lõi:** `docs/superpowers/plans/2026-11-11-eval-speed-cost.md`, bản 2.7.15.
  - Nội dung: timeout 60 phút; trang Đánh giá thay Compare; token/s; điểm và lỗi do leader chấm (`fleet review`); điểm bench; ước tính chi phí.
  - Q1–Q4 đã chốt ở mục 5; bench tốc độ chuẩn và tab review trong Jobs còn là tùy chọn chưa triển khai.
  - Backlog còn lại nằm ở `docs/reviews/2026-11-11-feedback-2.7.11-slime-run.md`.
- **Đã triển khai:** `docs/superpowers/plans/2026-11-12-eval-prices-jobs-groups-ram.md`, bản 2.7.16 (tok/s, form nhập giá, nhóm Jobs theo đợt, RAM App/Agent); model Codex sửa trong 2.7.17.
- Khi giao việc qua Fleet:
  - Worktree không có `node_modules`. Agent tự tạo junction tới `node_modules` của repo.
  - Leader phải `rmdir` junction đó trước khi merge hoặc discard, nếu không có thể xoá mất `node_modules` thật.
  - Hai agent chạy song song mà cần chung kiểu dữ liệu thì leader commit file hợp đồng `shared/*.ts` trước khi giao.
- Khi làm xong một plan: ghi release note, cập nhật dòng trạng thái trong chính plan đó và chỉ mục `docs/README.md`. Không để plan đã ship vẫn mang nhãn "chờ duyệt/chưa triển khai".
- Chỉ sửa file trong phạm vi brief. Không đưa token/API key vào log, fixture hay test.
- **Cơ chế đánh thức khi chờ tác vụ lâu:** Mọi lần gọi `invoke_subagent` hoặc lệnh chạy nền kéo dài (`package-desktop.ps1`, `npm run test:e2e`, `fleet`, `graphify update`) đều phải đặt kèm `schedule` (`DurationSeconds: 60..90`, gắn `TimerCondition` theo `conversationId`/`taskId` hoặc `"any"`). Khi timer đánh thức, phải kiểm tra `manage_subagents` + `transcript.jsonl` hoặc `manage_task(status)` để quyết định đặt timer chờ tiếp (nếu vẫn tiến triển) hay `kill` ngay (nếu kẹt `waiting_for_dependents`, treo hộp thoại ẩn hoặc lặp lỗi).
- Kiểm tra: `npx tsc --noEmit`, `npx vitest run`; task UI thêm `npm run test:e2e`.
- Build/đóng gói bản phát hành (bump version, scripts/package-desktop.ps1, release notes): main agent tự chạy, không giao subagent. Mỗi lần sửa code/UI xong đều phải đóng gói lại bản desktop và tăng version thêm 0.0.1 (patch). Quy trình: đổi version bằng lệnh thay chuỗi nếu nâng bản (xem test/release.test.ts để biết đủ file), chạy `powershell -ExecutionPolicy Bypass -File scripts/package-desktop.ps1 -OutputName AgentFleet-x.y.z`, rồi chỉ chạy `npx vitest run test/release.test.ts` và `npx tsc --noEmit`. Bỏ `desktop:check` khi `dotnet publish` đã thành công.
