# Thanh cuộn sát viền, chỉ hiện khi cuộn

Trạng thái: **Đang kiểm chứng bản 2.7.34**. Nhánh `codex/scrollbar-edge-autohide`.

- [x] Tái hiện hover làm hiện thumb khi đứng yên; khoảng cách vùng cuộn Jobs tới viền là 15 px.
- [x] Tách CSS scrollbar dùng chung: bỏ mũi tên, thumb bo tròn 4 px trong gutter cố định 6 px, chỉ hiện khi listener hiện có đánh dấu đang cuộn; ẩn sau 800 ms dừng cuộn.
- [x] Trên Chromium/WebView2 đặt `scrollbar-width` và `scrollbar-color` về `auto` để quy tắc pseudo-element có hiệu lực. Giữ fallback chuẩn cho engine khác.
- [x] Chuyển khoảng đệm Jobs/Log vào nội dung vùng cuộn; mép vùng cuộn cách viền ngoài 3 px, phần thumb thêm 1 px trong gutter. Không thay đổi cuộn độc lập, terminal hay cơ chế follow log.
- [x] Bỏ CSS scrollbar riêng của workspace picker và `thin` riêng của Dashboard để thống nhất hành vi.
- [x] Regression: ba test mới fail trước sửa; nhóm scrollbar/Jobs/divider/picker đạt 29/29 sau sửa.
- [x] Native WebView2 thật: không nút mũi tên, gutter 6 px, khoảng cách Jobs/Log 3 px, hover đứng yên ẩn, wheel hiện, dừng ẩn lại; sáng/tối không có page error. Đã xem ảnh ở 375/768/1440 sáng/tối.
- [ ] Kiểm tra đầy đủ, ảnh 375/768/1440 sáng/tối, native WebView2, đóng gói và kiểm tra release.

Nguồn xác minh cơ chế Chromium: [Chrome scrollbar styling](https://developer.chrome.com/docs/css-ui/scrollbar-styling), [MDN scrollbar-width](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Properties/scrollbar-width).

Phạm vi là scrollbar native trong giao diện web của Fleet; không thay đổi scrollbar do thư viện terminal tự vẽ. Các chỉnh sửa form/theme đang có trong workspace được giữ nguyên.
