# Brief cho Codex — Tab "Tiến độ dự án" (Project Process)

## Vai trò
Bạn là dev chính, làm việc trong repo `C:\TOOL\agent-fleet-upgrade` (Agent Fleet, React + Fastify + `node:sqlite`).
Đọc `AGENTS.md` và `docs/codex-debug-playbook.md` trước khi làm; tuân theo checklist mục 7 của playbook.

## Mục tiêu
Thêm tab mới **"Tiến độ dự án"** vào app web/desktop hiện tại (React, KHÔNG làm cho `native-slint`).
Giao diện phải bám **đúng** mockup đã duyệt:

`C:\TOOL\agent-fleet-upgrade\docs\mockups\project-process.html`
(mở bằng server tĩnh ở gốc repo, ví dụ `python -m http.server 5186`, rồi vào `/docs/mockups/project-process.html`).

Mockup là HTML/JS thuần với dữ liệu giả. Bạn phải chuyển nó thành component React dùng dữ liệu thật.
Khi mockup và brief này khác nhau, **brief thắng**.

---

## 1. Dữ liệu (server)

### 1.1. Nguồn dữ liệu — git trước, file bổ sung sau
1. **Đọc repo git trước** (thư mục dự án do người dùng chọn):
   - Nhánh: `git for-each-ref refs/heads --format=...` (tên, commit cuối, ngày).
   - Commit: `git log --all --numstat --date=iso-strict --format=<có sha, author, date, subject, body>`; gắn mỗi commit vào nhánh (nhánh đầu tiên chứa nó theo thứ tự trọng số, hoặc `git log <nhánh> --not <nhánh chính>`).
   - Đã merge: `git branch --merged <nhánh chính>`.
   - Mô tả nhánh: `git config branch.<tên>.description` nếu có.
   - **Bắt buộc** dùng hàm `git()` có sẵn trong `server/git.ts`, đặt `maxStdoutBytes`, giới hạn số commit (mặc định 2000) — bản 2.7.78 vừa sửa lỗi tràn heap, không được đọc không giới hạn.
2. **Bổ sung từ file** (chỉ khi git không có):
   - `.project/project.json` trong thư mục dự án: tên, ngày bắt đầu, deadline, nhánh chính, giai đoạn, trọng số, mẫu tên nhánh bỏ qua, mô tả nhánh do người dùng viết, nhánh ghim. (Không dùng thư mục `.fleet/` vì Fleet tự xoá `.fleet/` trong worktree sau khi commit — xem `docs/leader-guide.md`. Mockup còn ghi `.fleet/project.json`, bỏ qua chỗ đó.)
   - `PLAN.md` (hoặc file `.md` được nhập): task dạng checkbox `- [ ]` / `- [x]`, kèm chú thích tùy chọn `<!-- w:3 branch:feat/x due:2026-12-10 -->` (w = trọng số task 1–5).
   - `.csv` / `.json` nhập thêm: ghép cột (tên, trạng thái, nhánh, hạn, trọng số). `.json` xuất từ Jobs của Fleet cũng nhận.
   - File nhập lưu bản chuẩn hoá vào `.project/imports/` trong thư mục dự án.

### 1.2. Kiểu dữ liệu dùng chung
Tạo `shared/project.ts` (commit file này trước nếu chia việc song song): `ProjectConfig`, `Phase` (tối đa **10**), `BranchInfo`, `CommitInfo` (sha, branch, author, date, subject, body, files, add, del), `ProjectTask` (title, status `done|doing|blocked|todo`, branch, progress, due, weight, note), `BranchWeights`.

### 1.3. Trọng số nhánh (hàm thuần trong `shared/project.ts`, có test)
Điểm 0–100 = tổng có trọng số của 5 yếu tố đã chuẩn hoá 0–1:
- hoạt động gần đây 30% · khối lượng thay đổi 20% · số task gắn với nhánh 25% · gần mốc/deadline 15% · commit chưa merge 10%.
- Người dùng sửa % trong Cài đặt. Nhánh ghim luôn đứng trên cùng, ngay sau nhánh chính. Nhánh khớp mẫu bỏ qua (mặc định `fleet/*/t-*`, `dependabot/*`) không hiện.
- Mức: ≥70 Quan trọng, 40–69 Trung bình, <40 Thấp.

### 1.4. API (thêm vào `server/api.ts`, theo kiểu route + `objectSchema` sẵn có)
- `GET /api/project?repoPath=` → config + nhánh (có điểm) + task + giai đoạn + số liệu tổng (tiến độ, dự báo ngày xong theo tốc độ 7 ngày, task bị chặn/quá hạn, commit 30 ngày, +/− dòng).
- `PATCH /api/project` → ghi `.project/project.json` (giai đoạn, deadline, trọng số, mô tả nhánh, ghim…).
- `GET /api/project/commits?repoPath=&branch=&q=&sort=time|branch` → danh sách commit có phân trang.
- `POST /api/project/import` → nhận nội dung 1 hoặc nhiều file, trả về loại đã nhận dạng + số task/commit tìm thấy + cột cần ghép (CSV); có bước xác nhận trước khi ghi.
- Kiểm tra `repoPath` bằng `validateRepository` có sẵn.

---

## 2. Giao diện (web)

### 2.1. Tab mới
- Thêm view `'project'` vào `NAV` trong `web/src/ui/Workspace.tsx`, đứng ngay sau "Bảng điều khiển", nhãn `t('Project progress', 'Tiến độ dự án')`, icon `GitBranch` của `lucide-react` (thêm vào `web/src/components/Icon.tsx`).
- Code đặt trong `web/src/ui/project/`, CSS trong `web/src/styles/project.css` (import trong `web/src/theme.css`). Dùng biến màu/token sẵn có trong `reference.css`; mọi chuỗi qua `t(en, vi)`.

### 2.2. Bố cục — luôn vừa 1 màn hình, không cuộn trang
1. **Thanh đầu trang (1 dòng):** nút tên dự án có menu đổi dự án (dự án đang mở có ✓ xanh, cuối menu "Dự án mới…") · nhãn trạng thái có chấm nhấp nháy ("Rủi ro trễ N ngày" / "Đúng tiến độ") · 4 mục có icon + tooltip: thời gian, nhánh chính, nguồn dữ liệu, lần đọc git gần nhất · bên phải: chọn bố cục (3 kiểu), nút **Khối n/4**, nút đưa khối về mặc định, vạch ngăn, Đọc lại git (icon quay khi đang đọc), Nhập file, "Tạo bằng agent", Cài đặt.
2. **Dải số liệu:** Giai đoạn (ô tròn, xem 2.3) · Deadline (còn N ngày + nhãn "dự báo dd/mm") · Task (x/y + nhãn đỏ "N bị chặn" bấm để lọc + "N quá hạn") · Commit (số + "+x/−y" màu diff + nhãn xanh "Xem tất cả →" mở cửa sổ commit).
3. **Bảng 4 khối:** Dòng thời gian & nhánh · Trọng số nhánh · Task · Kế hoạch vs thực tế.
   - 3 kiểu chia: Trên–dưới (mặc định), 2 cột, 3 cột.
   - **Kéo dãn** đường ranh giữa các khối (min ~200px rộng, ~140px cao; bấm đúp để đặt lại; lưu theo từng kiểu).
   - **Kéo thả khối kiểu dock (VS/Unity):** nắm tiêu đề khối kéo sang khối khác — thả vào giữa = đổi chỗ; thả lên thanh tiêu đề = gộp thành thẻ; có lớp phủ xanh báo trước kết quả.
   - **Đóng khối** (× trên tiêu đề và trên từng thẻ); ô trống được khối bên cạnh lấn sang; mở lại ở menu **Khối**.
   - **Phóng to** 1 khối (⤢ / Esc để thu).
   - Mỗi khối chỉ hiện số dòng vừa khung, phần còn lại có nút "+N … nữa — xem tất cả" (phóng to khối).
   - Lưu bố cục, kích thước, vị trí khối, khối đóng vào `localStorage`.

### 2.3. Chi tiết từng phần (bám mockup)
- **Giai đoạn (tối đa 10):** ký hiệu vòng tròn nét mảnh, KHÔNG tô nền, KHÔNG đường nối. Xong = vòng + dấu ✓ **màu xanh lá** (có hiệu ứng vẽ nét + nảy khi tích); đang làm = vòng có cung quay (màu accent); chưa tới = vòng mờ; trễ = viền đỏ. Rê chuột = thẻ chi tiết (tên, ngày, số task xong, trạng thái). Bấm = tích/bỏ tích, ghi vào `.project/project.json`.
- **Dòng thời gian:** mỗi nhánh 1 làn, làn dày/đậm/cao theo trọng số; chấm = commit (to theo số dòng đổi); đường tách/merge về nhánh chính; vạch Hôm nay (xanh), Deadline (đỏ), Dự báo (cam nét đứt); khung nét đứt = phần dự báo còn lại của nhánh. Hàng trên cùng: vòng tròn giai đoạn tại ngày kết thúc (cùng ký hiệu với dải số liệu). Zoom 2 tuần / 5 tuần / tất cả. Tự ẩn nhánh trọng số thấp khi chật ("+N nhánh ẩn"). Bấm làn → cửa sổ chi tiết nhánh; bấm chấm → cửa sổ commit nhảy tới commit đó.
- **Trọng số nhánh:** mỗi nhánh 1 dòng: chấm mức · tên · mô tả (cắt ngắn) · số commit/task · thanh 5 màu theo yếu tố · điểm · nút ghim.
- **Task:** mỗi task 1 dòng: ô trọng số · tên · trạng thái bằng icon kiểu danh sách task của agent (✓ xanh xong, vòng quay + chữ "Đang làm" có hiệu ứng ánh sáng chạy, vòng có vạch chéo đỏ bị chặn, vòng nét đứt chưa làm) · nhánh · tiến độ · hạn (đỏ khi trễ, vàng khi ≤3 ngày) · nút "✦ Giao" hiện khi rê chuột. Ô hẹp thì tự ẩn cột nhánh/tiến độ, trạng thái chỉ còn icon.
- **Kế hoạch vs thực tế:** đường kế hoạch tuyến tính, thực tế (vùng tô nhạt), dự báo, vạch deadline; tự co theo khung.
- **Cửa sổ commit:** sắp xếp theo thời gian (gom theo ngày) hoặc theo nhánh (gom theo nhánh, có mô tả nhánh); lọc nhánh; tìm theo nội dung/sha/người làm; bấm 1 commit để mở body + danh sách file.
- **Cửa sổ nhánh:** mô tả sửa được (ghi nguồn: bạn viết / git / AI tóm tắt) + nút "Nhờ agent viết lại từ commit", thời gian, trạng thái merge, commit, task gắn, lý do điểm, 3 commit gần nhất.
- **Cài đặt dự án (ngăn bên phải):** tên, ngày bắt đầu, deadline, nhánh chính, cách tính tiến độ; **danh sách giai đoạn** (ô tích, tên, ngày bắt đầu/kết thúc, xoá, kéo đổi thứ tự, đếm n/10, "+ Thêm giai đoạn" khoá khi đủ 10, "✦ Nhờ agent đề xuất"); thanh kéo % 5 yếu tố trọng số; ngưỡng; mẫu tên nhánh bỏ qua.
- **Nhập file:** kéo thả nhiều file, hiện loại nhận dạng + số task/commit tìm thấy, cảnh báo cần ghép cột.

### 2.4. Agent (dùng hạ tầng Fleet có sẵn)
- **Chat nổi:** nút "✦ Hỏi agent" ở góc phải dưới (Ctrl+J). KHÔNG làm thanh lệnh ngang cố định. Cửa sổ chat có chọn agent (mặc định **Qoder · `--model DeepSeek-Flash`**), gợi ý câu hỏi, Enter gửi. Bấm "✦ Giao" trên task → mở chat kèm ngữ cảnh task.
- Gửi = tạo plan/task Fleet qua `POST /api/plans` + `POST /api/tasks` sẵn có; kết quả xem ở tab Công việc. Mọi thay đổi file do agent đề xuất (PLAN.md, mô tả nhánh, giai đoạn) phải được người dùng **duyệt trước khi ghi**.
- **"Tạo bằng agent" (trình 4 bước):** 1. chọn thư mục (trống → `git init`; repo có sẵn → agent đọc code + git log trước) · 2. mô tả dự án, chọn agent, chọn file cần tạo · 3. agent chạy qua Fleet, hiện tiến trình · 4. xem/sửa `.project/project.json`, `PLAN.md`, `BRANCHES.md`, `README.md` rồi mới ghi.

### 2.5. Phong cách & hiệu ứng (tham khảo Antigravity 2.0 / Codex / Claude Code)
- Icon Lucide (`lucide-react` đã có), nét đều; mỗi khối có icon đầu tiêu đề.
- Nhấn: nút `scale(.98)`, nút icon `scale(.94)`; hover đổi nền/viền 150ms; `:focus-visible` có viền accent.
- Tooltip cho mọi nút chỉ có icon (hiện sau ~350ms).
- Menu bật ra, hộp thoại/chat/toast trượt vào; toast có chấm màu theo loại, tối đa 3.
- Khối hiện dần lần lượt khi mở trang. Tôn trọng `prefers-reduced-motion` và `data-motion` sẵn có.
- Màu: tránh khối màu đậm "rẻ tiền"; xanh lá chỉ cho trạng thái xong/dấu tích, đỏ cho trễ/bị chặn.

## 3. Thay đổi áp dụng toàn app
- **Phông chữ:** đổi `--sans` / `--display` mặc định và preset `html[data-font="system"]` trong `web/src/styles/reference.css` sang `system-ui, -apple-system, 'Segoe UI', Roboto, sans-serif`. Giữ nguyên preset Inter và Bricolage.
- **Thu gọn menu bên:** thu thành cột icon ~52px (vẫn bấm chuyển trang được, rê chuột hiện nhãn, nhãn "MỚI" thành chấm), nút ở đầu topbar + Ctrl+B, nhớ trạng thái. Không ẩn hẳn.

## 4. Kiểm thử
- Vitest: hàm trọng số; parser `PLAN.md` (checkbox + chú thích); parser `git log --numstat` (dùng repo fixture nhỏ tạo trong test); parser CSV/JSON; route `/api/project` (repo hợp lệ/không hợp lệ, giới hạn commit).
- Playwright `test/e2e/project-process.spec.ts`: mở tab; ở 1440×900 **không có cuộn trang**; tích giai đoạn → đếm tăng + ✓ xanh; mở cửa sổ commit và đổi "Theo nhánh"; đổi 3 kiểu bố cục; đóng khối Task rồi mở lại; kéo thả đổi chỗ 2 khối; thu gọn menu bên thành cột icon. Ảnh ở 3 độ rộng × 2 theme (playbook mục 7).
- Chạy: `npx tsc --noEmit`, `npx vitest run`, `npm run test:e2e`.

## 5. Ràng buộc
- Làm trên nhánh `feat/project-process` tạo từ `main`. Không sửa `native-slint/`.
- **Không** bump version, **không** chạy `scripts/package-desktop.ps1`, không viết release note — leader làm.
- Worktree không có `node_modules`: tự tạo junction tới `node_modules` của repo và ghi rõ trong báo cáo để leader `rmdir` trước khi merge.
- Không đưa token/API key vào log, fixture, test.
- Chỉ sửa file trong phạm vi: `server/` (route + module project mới), `shared/project.ts`, `web/src/ui/project/**`, `web/src/ui/Workspace.tsx`, `web/src/components/Icon.tsx`, `web/src/styles/project.css`, `web/src/styles/reference.css` (phông + thu gọn menu), `web/src/theme.css`, `test/**` liên quan.
- Nếu việc quá lớn cho một lượt, làm theo thứ tự và commit từng phần: (1) shared + server + test → (2) khung tab + dải số liệu + 4 khối tĩnh → (3) dock/kéo dãn/đóng khối → (4) cửa sổ commit/nhánh/cài đặt/nhập file → (5) chat + trình tạo bằng agent → (6) phông + menu thu gọn toàn app.

## 6. Báo cáo khi xong
- Danh sách commit + `git diff --stat`.
- Kết quả `tsc`, số test vitest, kết quả e2e, đường dẫn ảnh chụp.
- Những phần chưa làm hoặc chưa kiểm chứng, và chỗ nào bạn tự quyết khác mockup (kèm lý do).
