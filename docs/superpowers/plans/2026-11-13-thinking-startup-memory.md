# Thinking trong Jobs và giảm chi phí khởi động

Trạng thái: **Đã triển khai và đóng gói trong [2.7.33](../../releases/2.7.33.md)**. Nhánh: `codex/jobs-thinking-startup-memory`.

## Phạm vi

- [x] Lưu `reasoningEffort` theo run, có migration cộng thêm cột; API/CLI nhận thinking khi tạo/retry/continue.
- [x] Jobs hiển thị thinking; composer và retry chọn mức theo metadata của model. Chuyển model/agent đặt lại lựa chọn; retry cùng model giữ lựa chọn. Có thể chọn mặc định CLI.
- [x] Chỉ truyền override cho lượt chạy: Codex `-c model_reasoning_effort=...`, AGY `--effort`, Qoder `--reasoning-effort`, OpenCode `#variant`, DSH `--effort`. Không sửa cấu hình người dùng.
- [x] Codex quota đọc qua app-server stdio `account/rateLimits/read`; không tạo thread/login/PTY. Chỉ giữ quota, thời điểm reset và balance, bỏ account ID và opaque reset-credit IDs.
- [x] AGY sampler chỉ đọc `/usage`, bỏ lượt `/credits` không cần cho calibration. Dashboard vẫn đọc cả hai. Không giả định có API quota nội bộ của AGY.
- [x] Tokenizer Qoder được import khi bắt đầu run Qoder; gói desktop tách module động để không nạp tokenizer ở startup.
- [x] Thống kê đọc log theo khối 64 KiB, giữ đúng UTF-8 và các tổng, không nạp toàn bộ log thành mảng rồi đọc lại để dò normalized events.
- [x] Jobs, composer, Resources, Evaluate, Guide, Connections và ToolDetail nạp khi mở; terminal đang sống vẫn được giữ mount.
- [x] Hoàn tất test toàn bộ (1.254 unit, 288 E2E), native smoke trước/sau và đóng gói 2.7.33; kiểm tra release 4/4 và TypeScript đạt sau đóng gói.

## Nguồn thinking và quota đã kiểm tra ngày 13/11/2026

| CLI | Nguồn ưu tiên | Phạm vi thực tế |
| --- | --- | --- |
| Codex | `models_cache.json`, `supported_reasoning_levels` | Từng model có tập mức riêng; cache thật có `ultra` ở Sol/Astra/Terra, Luna chỉ đến `max`. Không dùng một danh sách chung cho mọi model. |
| AGY 1.5.8 | `-p /effort --output-format json` | Trả `command.data.available/current/adjustable`; chỉ đọc, cache trong phiên Fleet 24 giờ. Đã thử với `gemini-4-argon-medium`: low/medium/high. |
| Qoder 1.1.86 | Bảng tham số chính thức, đối chiếu `--list-models` và `--help` | Chỉ liệt kê mức của tên model có nguồn khớp chính xác. Những tên mới như DeepSeek-Flash/Kimi-K3.1-Pro chưa có đối chiếu đầy đủ giữ mặc định; không suy diễn từ model gần tên. |
| OpenCode 2.2.5 | Variants của model trong config local, hoặc variant được CLI catalog liệt kê | Hỗ trợ config `provider/variants` dạng object đang cài và dạng `providers/variants` array của tài liệu hiện tại. Không xuất options/credentials của provider. |
| DSH | `reasoning.efforts` trong catalog runtime qua bridge DSH Chat | Bridge chỉ bổ sung metadata levels; runtime vẫn kiểm tra mức trước khi chạy. |

Nguồn chính thức:

- [Codex configuration: model_reasoning_effort](https://learn.chatgpt.com/docs/config-file/config-reference)
- [Codex App Server: initialization và account/rateLimits/read](https://learn.chatgpt.com/docs/app-server)
- [AGY /effort và override theo lượt](https://antigravity.google/docs/cli/commands/effort/)
- [Qoder: model parameters và thinking effort](https://docs.qoder.com/cli/model)
- [OpenCode: variants theo catalog](https://opencode.ai/docs/models/)
- [Kho public AGY](https://github.com/google-antigravity/antigravity-cli) chủ yếu công bố README, examples và changelog; chưa tìm thấy implementation để dùng một API quota nhanh hơn đã được xác minh.

## Số đo phát triển

Các phép đo local sau là theo pha, không phải cam kết thời gian mở app trên mọi máy:

| Phép đo | Trước | Sau |
| --- | ---: | ---: |
| Import server API từ source, thời gian | 730 ms | 498 ms |
| Import server API, RSS tăng thêm | 76.6 MiB | 35.5 MiB |
| Snapshot trên 4 run, ~60 MB log giả lập | 362 ms | 135 ms |
| Snapshot, RSS tăng thêm | 204.9 MiB | 9.6 MiB |
| Snapshot, peak RSS của tiến trình | 305.2 MiB | 93.8 MiB |
| Tổng input của bộ log thử | 400 | 400 |
| Codex quota API thật | Không đo PTY lại | 1.432–2.095 giây |

Lệnh đo: `npx tsx .tmp/measure-server-import.mts`, `node --expose-gc --import tsx .tmp/bench-observability.mts`, `npx tsx .tmp/verify-codex-rpc.mts`. Bộ log đo là dữ liệu giả lập, không phải log người dùng.

Native smoke với profile mới không agent: 2.7.32 App private RAM 392.105.984 byte, 2.7.33 là 367.534.080 byte (373,9 → 350,5 MiB; khoảng 6,3% trong một lượt đo mỗi bản). Cả hai exit 0, 9 tiến trình, Agent RAM bằng 0. Tổng smoke 19.311 → 18.479 ms chứa khoảng chờ cố định 16 giây, không dùng làm số đo thời gian giao diện sẵn sàng. Kết quả test cuối và kích thước gói nằm ở [release note](../../releases/2.7.33.md).
