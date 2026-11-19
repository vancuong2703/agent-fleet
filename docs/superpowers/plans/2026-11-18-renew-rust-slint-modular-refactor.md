# Kế hoạch tái cấu trúc mã nguồn Rust + Slint (`native-slint` Workspace, `export global` UI State & Vertical Slices)

> **Trạng thái:** Đã hoàn thành và kiểm chứng trong [`AgentFleetSlint-0.6.4`](../../releases/slint-0.6.4.md) (18/11/2026) — hoàn tất cả 2 Wave qua `/swarm` (`325/325` workspace tests, `57/57` PNG smoke, `contract.test.ts` + `contract-v2.test.ts` `7/7`, `renew-g3-check.mts` `passed` với `57.25 MiB` / `207` UIA controls).

**Mục tiêu:** Giải quyết triệt để tình trạng mỗi lần sửa UI hoặc Rust bản Slint đều chậm và khó bảo trì bằng 4 trụ cột kiến trúc:
1. **Tách Cargo Workspace (`native-slint/Cargo.toml`):** Tách 4 crate riêng biệt (`agent-fleet-core`, `fleet-cli`, `fleet-slint-ui`, `agent-fleet-slint`) để:
   - Sửa `.rs` trong `agent-fleet-slint` (logic UI, view-model, callback, terminal, bus) **không biên dịch lại 326.289 dòng `out/app.rs` của Slint** (`fleet-slint-ui`).
   - Sửa `agent-fleet-core` hoặc `fleet-cli` **không chạm Slint** và chạy test thuần Rust trong vài giây.
2. **Tối ưu tốc độ build, test & smoke (`scripts/`):** Gỡ trần `--jobs 4` trong `slint-preview.ps1`, bật `[profile.dev.build-override] opt-level = 2` cho `i-slint-compiler`, `[profile.dev.package."*"] opt-level = 1`, bổ sung cờ `-Fast` cho `package-slint.ps1` và `--pages`/`--variants` cho `slint-smoke.mts` (vẫn giữ nguyên chế độ đầy đủ mặc định cho Gate G3).
3. **Chuyển Slint UI sang mô hình `export global` theo từng trang (`ui/state/*.slint`):** Loại bỏ 258 `property` + 87 `callback` khoan xuyên qua `App` trong `ui/app.slint`, giúp `app.slint` chỉ còn shell layout & routing (~500 dòng) và mỗi trang tự gắn vào global state của riêng mình.
4. **Chia lát cắt dọc Rust theo từng trang (`src/pages/*.rs`):** Tách `src/main.rs` (5.980 dòng) và `src/view_model.rs` (5.903 dòng) cùng `src/bin/fleet.rs` (4.978 dòng) thành các module nhỏ gọn theo chức năng/trang.

---

## Ràng buộc bất biến (Không được phá vỡ)

- Tên file thực thi đầu ra trong `target/{debug,release}/` giữ nguyên 100%: `agent-fleet-slint.exe`, `agent-fleet-core.exe`, `fleet.exe`.
- `native-slint/Cargo.toml` vẫn giữ package `agent-fleet-slint` với `slint = { version = "=1.18.1", default-features = false, features = ["std", "backend-winit", "renderer-software", "accessibility", "compat-1-2"] }` để vượt qua kiểm tra bảo mật tính năng Slint của `scripts/renew-g3-check.mts`.
- Toàn bộ 364 Rust tests (hoặc tương đương đầy đủ trên workspace), `contract.test.ts`, `contract-v2.test.ts`, `--local-pty-smoke`, `slint-smoke.mts` (57 ảnh PNG mặc định) và `renew-g3-check.mts` phải PASS.
- Mọi lời gọi `include_str!` / `CARGO_MANIFEST_DIR` trong `crates/agent-fleet-core` phải được cập nhật chính xác theo độ sâu thư mục mới (`find_repo_root_from`).

---

## Kiến trúc đích

```text
native-slint/
  Cargo.toml                         # [workspace] + root package `agent-fleet-slint`
  Cargo.lock                         # Giữ nguyên tại native-slint/Cargo.lock
  crates/
    agent-fleet-core/                # Crate lõi thuần Rust (0 Slint deps)
      Cargo.toml                     # [lib] name = "agent_fleet_core", [[bin]] name = "agent-fleet-core"
      src/
        lib.rs                       # core, dsh_bridge, protocol, win_pty
        dsh_bridge.rs
        protocol.rs
        win_pty.rs
        bin/agent_fleet_core.rs
        core/...                     # adapters, http_server, migration, service, store, ...
    fleet-cli/                       # Crate CLI thuần Rust (0 Slint deps)
      Cargo.toml                     # [[bin]] name = "fleet"
      src/
        main.rs, client.rs, format.rs, jobs.rs, review.rs, ops.rs, tests.rs
    fleet-slint-ui/                  # Crate biên dịch Slint cô lập (out/app.rs 326k dòng)
      Cargo.toml
      build.rs                       # slint_build::compile("../../ui/app.slint")
      src/lib.rs                     # slint::include_modules!()
  ui/
    tokens.slint, types.slint, widgets.slint
    state/                           # Export globals theo từng trang (Wave 2)
      shell_state.slint, dashboard_state.slint, agents_state.slint,
      jobs_state.slint, job_detail_state.slint, terminal_state.slint,
      eval_state.slint, usage_state.slint, diagnostics_state.slint, settings_state.slint
    app.slint                        # Shell thuần túy + routing (~500 dòng)
    *_panel.slint, job_detail.slint  # Bind thẳng vào Global State của trang mình
  src/
    main.rs                          # Entrypoint gọn (~250-350 dòng)
    app_state.rs                     # AppController, UiEvent, Core boot, Bus pump
    cli_args.rs                      # Parse CLI & smoke runners
    clipboard.rs                     # Win32 clipboard
    close_policy.rs                  # Mode A/B close evaluation & probe
    demo.rs                          # DemoData & build_demo_data()
    backend.rs, bus.rs, preferences.rs, terminal.rs, term_session.rs
    pages/
      mod.rs, common.rs, dashboard.rs, agents.rs, jobs.rs, job_detail.rs,
      terminal.rs, eval.rs, usage.rs, connections.rs, settings.rs
```

---

## Kế hoạch 2 Wave

### Wave 1 — Tách 4 Cargo Workspace Crates & Tăng tốc Scripts
1. **`core-crate`**: Chuyển `agent_fleet_core` + `agent-fleet-core` sang `native-slint/crates/agent-fleet-core/`, sửa `use crate::dsh_bridge;` trong `core/usage.rs`, sửa `include_str!` và `CARGO_MANIFEST_DIR`, xóa file cũ đã di dời.
2. **`cli-crate`**: Chuyển & tách `src/bin/fleet.rs` (4.978 dòng) thành các module gọn trong `native-slint/crates/fleet-cli/src/`, giữ nguyên 100% lệnh CLI, JSON output và unit tests, xóa `src/bin/fleet.rs`.
3. **`ui-crate`**: Tạo `native-slint/crates/fleet-slint-ui/` (`build.rs` + `src/lib.rs`), cập nhật `native-slint/Cargo.toml` thành `[workspace]` + `[profile.dev.*]` tối ưu, xóa `native-slint/build.rs`, cập nhật phần đầu `src/main.rs` dùng `pub use fleet_slint_ui::*;` + `pub use agent_fleet_core::protocol;`.
4. **`scripts-speedup`**: Nâng cấp `scripts/slint-preview.ps1` (bỏ `--jobs 4`, thêm `-Jobs`/`-Package`/`-Workspace`), `scripts/package-slint.ps1` (hỗ trợ workspace + `-Fast`), `scripts/slint-smoke.mts` (`--pages`/`--variants`/`--skip-*`), `scripts/renew-g3-check.mts` (tương thích workspace crates).
5. **`verifier`**: Chạy `slint-preview.ps1 -Action test -Workspace`, `npx tsc --noEmit`, `vitest run test/renew/contract*.test.ts` để xác nhận Wave 1 xanh 100% trước khi sang Wave 2.

### Wave 2 — Tách Slint `export global` & `src/pages/*.rs` Vertical Slices
1. Định nghĩa bộ `native-slint/ui/state/*.slint` và cập nhật `app.slint` + 10 panel `.slint` dùng trực tiếp globals (chia nhóm panel không trùng file).
2. Tách `src/main.rs` và `src/view_model.rs` sang `src/demo.rs`, `src/cli_args.rs`, `src/clipboard.rs`, `src/close_policy.rs`, `src/app_state.rs`, `src/pages/*.rs`.
3. Kiểm chứng toàn diện (`cargo test --workspace`, `package-slint.ps1`, `slint-smoke.mts` 57 PNGs, `renew-g3-check.mts`, `vitest`, `tsc --noEmit`, `graphify update .`), nâng patch `0.6.4` và ghi release note.
