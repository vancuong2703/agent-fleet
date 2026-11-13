# Usage gọn và sửa quy ước Input/Cache

Trạng thái: đã triển khai và đóng gói trong 2.7.20, ngày 13/11/2026. Xem [release note](../../releases/2.7.20.md).

- [x] Tái hiện trên app: Usage ở 1920×1010 có vùng nội dung cao 951 px nhưng scrollHeight 1773 px; model mở sẵn. Log cho thấy AGY/DSH trả input riêng cache; OpenCode lịch sử cũng có quy ước cũ.
- [x] Chuẩn hóa AGY/DSH sang input tổng ở parser; đánh dấu event đã chuẩn hóa. Migration v2 sửa run đóng khi log khớp ledger, bỏ trùng/cumulative và không cộng cache lần hai. OpenCode chỉ sửa khi log chứng minh cache > input, không suy đoán các log mơ hồ.
- [x] API giữ `tokens.input` gồm cache, thêm `tokens.uncachedInput` tính từng entry và số entry thiếu breakdown. UI dùng Input không cache ở KPI, bảng và biểu đồ; thiếu cache không được mượn breakdown của entry khác.
- [x] Bỏ khối tiêu đề/mô tả thừa, KPI dạng viên thuốc viền đồng màu; model đóng mặc định. Usage và Evaluate dùng chiều ngang tối đa 1920 px; Usage đặt biểu đồ và bảng agent cạnh nhau từ 1500 px.
- [x] Điểm hiện trung bình `/10`, dòng riêng ghi số lượt thực sự có điểm, không dùng tổng review có thể gồm lượt chưa chấm.
- [x] Vitest 1198/1198 pass; E2E 278 pass, 2 lỗi vòng Dashboard cũ được ghi trong release note; đã xem ảnh 375/768/1440/1920 sáng/tối và đóng gói desktop 2.7.20. Sau build: release test 4/4 và TypeScript pass. Chưa nghiệm thu thao tác EXE native/job CLI thật.

Không đổi geometry cửa sổ người dùng đã lưu. Khi mở chi tiết model hoặc ở cửa sổ nhỏ, trang được cuộn để nội dung vẫn truy cập được.
