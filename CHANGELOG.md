# Changelog

## 0.4.6
- Ô nhập của khung quản trị (giao diện Material và Classic) có chữ 16px khi màn rộng dưới 992px, để Safari trên iPhone không tự phóng to trang lúc chạm vào ô. Màn rộng hơn không đổi.

## 0.4.5
- Trang Ngôn ngữ, Thư viện media và thao tác hàng loạt hiện lỗi của máy chủ theo ngôn ngữ giao diện. Dự án thêm vào `lang/<locale>/admin.json`: `resource.errors.bulk`; `media.errors.*` (`missing`, `size`, `type`, `extension`, `image`, `pixels`); `languages.errors.*` (`count`, `locale`, `region`, `duplicate`, `unpublished`, `content_default`, `other_locale`, `confirm`, `params`, `unknown_key`, `duplicate_key`, `bad_key` có `:key`, `json` có `:detail`, `json_limit`, `depth`). Thiếu khoá thì hiện nguyên câu của máy chủ. Thông điệp trong JSON của API không đổi.
- Thư viện media: tải tệp bị từ chối nay kèm lý do cụ thể (sai loại, quá lớn, phần mở rộng không khớp…); trước đây chỉ có một câu chung.

## 0.4.4
- Đổi ngôn ngữ khung quản trị chạy ngay trên DB mới: khi `saola_locales` còn trống, `GET {prefix}/_dictionary/{locale}` phục vụ các ngôn ngữ trong `AdminHost::locales()` từ tệp `lang/`. Trước đây trả 404 cho tới khi có người mở trang Ngôn ngữ.

## 0.4.3
- Form quản lý dịch lỗi ô của `ResourceStore` sang ngôn ngữ giao diện qua khoá `admin.resource.errors.*`: `required`, `taken`, `format`, `invalid`, `max_characters`, `min_characters`, `max_value`, `min_value` (bốn khoá cuối có `:limit`). Dự án thêm các khoá này vào `lang/<locale>/admin.json`; thiếu khoá thì vẫn hiện câu tiếng Anh. Thông điệp trong JSON của API không đổi.

## 0.4.2
- Resource: ô không bắt buộc bị để trống mà cột trong DB là `NOT NULL` nay trả 422 `Required.` tại đúng ô, gom cùng các lỗi khác. Trước đây ghi `NULL` và trả 500. Ô không gửi lên lúc tạo vẫn nhận giá trị mặc định của cột.

## 0.4.1
- Views và client khai kiểu cho dữ liệu vào, state và callback (`app/contracts/models`) thay cho `any`; hành vi không đổi.

## 0.4.0
- **Phá vỡ tương thích:** yêu cầu `laravel-rust` 0.4 và `saola-kit` 0.8.

## 0.3.2
- Thêm `language::store::HybridStore`: nguồn từ điển runtime (`lang/<locale>/*.json` là gốc, bản đã nhập/xuất bản đè lên) và `sync_from_files` nạp tệp vào bảng `saola_*`. Trước đây mỗi project tự chép phần này.

## 0.3.1
- Nhận `saola-kit` 0.5 hoặc 0.6. Ghi riêng 0.5 thì app dùng `saola-kit` 0.6 kéo hai bản `saola-kit` và lệnh `saola:*` bị đăng ký hai lần.

## 0.3.0
- **Phá vỡ tương thích:** yêu cầu `laravel-rust` 0.3 và `saola-kit` 0.5 (bỏ hỗ trợ `laravel-rust` 0.1/0.2, `saola-kit` 0.2–0.4).
- `create_settings_table` và `create_resource_events_table` nhận `&mut laravel::db::Transaction` (tên cũ `AnyTransaction`).

## 0.2.4
- Nhận `saola-kit` 0.4 (`>=0.2, <0.5`). Ứng dụng dùng kit 0.4 không còn kéo thêm bản 0.3 riêng cho gói này. Trước đây `ClientCatalogs` lấy từ container theo kiểu của bản kit cũ nên không tìm thấy.

## 0.2.3
- `DynRow` đọc được cột `json`/`jsonb` của PostgreSQL (trước đây `ResourceStore::find/update/list` lỗi 500 với bảng có cột JSON, ví dụ `users.profile`). Văn bản vẫn đọc trước, JSON chỉ là đường lui.

## 0.2.2
- Nhận `saola-kit` 0.2 hoặc 0.3 (`>=0.2, <0.4`), để project dùng saola-kit 0.3 không phải kéo thêm một bản 0.2 (hai bản thì kiểu i18n như `TextResolver` không khớp nhau).

## 0.2.1
- Trang Cài đặt hiển thị các trường theo thứ tự khai báo trong `SettingsGroup::new` (trước đây xếp theo bảng chữ cái do `BTreeMap`). Thêm `SettingsGroup::ordered_fields()`.

## 0.2.0
- Gói kèm nguồn giao diện `resources/saola/admin` (theme Classic và Material, `app/`, `build/`), cùng cấu trúc với gói PHP `saola/admin`. Project biên dịch nguồn này qua `scripts/build-sao.sh` và ghi đè từng view theo cùng đường dẫn; không chép vào repo.
- Thêm `panel`: `AdminHost` (điểm nối project), `shell`/`page`/`home`/`settings_show`, `MenuEntry`, `SettingsEntry`, `Account`, `Locales`. Cùng hợp đồng JSON với `PanelData` của gói PHP; project vn360plus-rust đã chuyển sang dùng.
- Thêm `media` và `language` (handler + logic, generic theo `AdminHost`), cùng hợp đồng JSON/bảng với gói PHP. Phụ thuộc mới: `saola-kit` (feature `i18n`), `image`, `getrandom`.
- Thêm `manager`: engine trang danh sách/biểu mẫu (`Def`, `Col`, `Fld`, `list_page/create_page/edit_page`, `api_create/api_update/api_bulk/api_state`) cùng các hook `AdminHost` để project cung cấp định nghĩa và phần ghi.
- Dọn view (Classic + Material; gồm shell, settings, languages, media, ui/*): dùng `#if/#elseif/#else/#foreach/#key` trên thẻ thay cho `@if/@foreach` bọc một thẻ, thống nhất `text()` thay `__()`, bỏ các `?? mặc định` thừa; bảy view input chỉ chuyển tiếp (`checkboxes`, `image`, `json`, `markdown`, `richtext`, `relation`, `switch`) được thay bằng bảng ánh xạ trong `components/input.sao`.
- `Cargo.toml`: `include` thêm `resources/**`.

## 0.1.3
- Added `Resource::validate(fn(&Map) -> Vec<(field, message)>)`: cross-field rules run on create and update against the record as it would be after the write.
- Added `FieldKind::Secret` (write-only settings field, e.g. SMTP password): stored encrypted with `laravel::crypt`, shown to clients as an empty string when set and absent when unset, read server-side with `SettingsStore::secret` / `SettingsStore::values`. Must be neither localized nor public.

## 0.1.2
- Added `RecordGuard<U>`: per-record veto after `ResourceAuthorizer` for update/delete/restore/purge and every bulk item (receives the current record and, on update, the incoming values; one vetoed item rejects the whole bulk with 403).

## 0.1.1
- Added `resource`: `AdminRegistry`, `Resource`/`Field`, `ResourceStore`, JSON `_api` (`mount_routes`), `ResourceAuthorizer`.
- Validation rules (`max`, `min`, `regex`, `unique`), optimistic revisions, audit table, idempotent create, bulk trash/restore/purge.
- Verified on PostgreSQL 16 and SQLite; works with `laravel-rust` 0.1 and 0.2 (requirement widened to `>=0.1, <0.3`).
