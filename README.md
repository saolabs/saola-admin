# saola-admin

Khu quản trị dùng chung cho ứng dụng Saola trên Laravel for Rust. Bản Rust của gói PHP `saola/admin` (`../admin`).

## Gói này có gì

| Phần | Vị trí | Trạng thái |
|---|---|---|
| Settings: registry, schema, kho DB, API JSON có revision | `src/settings` | có |
| Resource/CRUD: registry, store, API `_api`, revision, audit, bulk, `ResourceAuthorizer`, `RecordGuard` | `src/resource` | có |
| **Giao diện**: theme **Classic** và **Material**, controller client `App.Admin`, input, shell, trang resource/settings/media/languages | `resources/saola/admin` | có (nguồn `.sao` + TS/CSS) |
| **Khung và trang Settings**: menu, thương hiệu, tài khoản, ngôn ngữ, trang chủ, `settings_show`; điểm nối `AdminHost` | `src/panel.rs` | có |
| **Media**: thư viện (`saola_media`), upload kiểm chữ ký nhị phân, sửa/xóa mềm có revision, tệp công khai | `src/media.rs` | có |
| **Ngôn ngữ**: chính sách locale, xuất → xem trước → nháp → xuất bản theo lô, từ điển giao diện | `src/language.rs` | có |
| Trang danh sách/form resource (`management`): truy vấn, lọc/sắp/phân trang, JSON trang, `_api` tạo/sửa/hàng loạt/trạng thái, revision | `src/manager.rs` (`Def`/`Col`/`Fld` + hook `AdminHost`) | có |

`resources/saola/admin` cùng cấu trúc với gói PHP: `app/` (state, controller, contract `App.Admin`), `themes/{classic,material}/{app,views,assets}`, `build/themes.mjs`, `context.manifest.json`. Theme Material dùng Bootstrap/Velzon cục bộ trong `assets/vendor/material` (khoảng 16 MB; cần rút gọn font trước khi đưa lên crates.io, giới hạn 10 MB).

## Cái nào của admin, cái nào của project

**Của gói admin**: mọi view `.sao` trong `themes/*/views`, TS/CSS trong `app/` và `themes/*/app|assets`, tên view (`admin.pages.resource`, `admin.components.input`…), hợp đồng JSON của Settings/Resource, khóa lang `admin.*` của giao diện.

**Của project**: model `User` và guard, `ResourceAuthorizer`/`RecordGuard`/`CellCatalog`, định nghĩa `Resource`/`Field`, nhóm Settings, menu, màn nghiệp vụ riêng, secret, nhãn lang riêng, và CSS/view chỉ project dùng. Gói không `use` gì của project và không suy luận quyền từ cột nào.

Project **không chép** nguồn giao diện vào repo của mình.

## Điểm nối `AdminHost`

Project hiện thực `saola_admin::panel::AdminHost` một lần (ví dụ `vn360plus-rust/src/modules/admin/host.rs`) rồi gọi `panel::page/home/settings_show` từ handler của mình:

| Gói biết | Project cung cấp |
|---|---|
| Hình dạng JSON của khung, trang Settings, media, ngôn ngữ; bảng `saola_media`/`saola_locales`/`saola_translation_*`/`saola_language_*` (migration do project tạo); vòng xuất/nhập/xuất bản; chính sách locale | `User` và guard, `can_access`/`can` (quyền), `menu()`, `settings_entries()`, `account()`, `locales()`, `render()` (SSR/hydrate), `actor()`, `media_url()`, nguồn từ điển runtime (`seed_languages()`, `dictionary_changed()`), nhãn lựa chọn, URL gửi thử |
| Tên view `admin.pages.*` | URL, tên route và middleware (project đăng ký route) |

## Dùng giao diện trong một project

`scripts/build-sao.sh` của project trộn nguồn gói với phần của project ở thư mục tạm rồi biên dịch (thứ tự ưu tiên tăng dần):

1. `$SAOLA_ADMIN_DIR/resources/saola/admin/themes/<theme>/views/**` (gói; mặc định `../saola-admin`)
2. `resources/saola/admin/themes/<theme>/views/**` của project: ghi đè một view của gói theo cùng đường dẫn
3. `resources/saola/admin/views/**` của project: view riêng, dùng với mọi theme

Project chỉ giữ `resources/saola/admin/context.manifest.json`:

```json
{ "context": "admin", "contract": 1, "defaultTheme": "material" }
```

Phía client (Vite/TS) alias `@sao/admin` và `@admin` về `$SAOLA_ADMIN_DIR/resources/saola/admin`, và `@saolabs/client` về bản của project (một runtime duy nhất). `resources/js/app.ts` import `@sao/admin/themes/<theme>/app/bundle`; theme ở đó phải trùng `defaultTheme`.

Đổi theme: sửa `defaultTheme` và dòng import trong `app.ts`, rồi `npm run build:sao && npm run build`.


**Trang resource**: gói giữ engine (`manager`); project chỉ khai `Def` từng tài nguyên (bảng, cột, trường, quyền) và các hook `AdminHost` `resource/translate/field_options/record_values/field_matrix/row_details/save_record/remove_record` (phần ghi thật và dữ liệu riêng như ma trận quyền, chi tiết Góp ý).
