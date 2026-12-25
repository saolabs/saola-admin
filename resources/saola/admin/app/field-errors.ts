/**
 * The server words its refusals in one language (`src/resource/store.rs` and saola-kit in English, the other modules in Vietnamese);
 * the panel shows them in its own from `admin.<screen>.errors.*`. A message or key nobody translated stays as the server sent it.
 * `tests/field_errors.rs` keeps both sides in step.
 */
const MESSAGES: Array<[RegExp, string]> = [
    [/^Required\.$/, 'resource.errors.required'],
    [/^Already taken\.$/, 'resource.errors.taken'],
    [/^Invalid format\.$/, 'resource.errors.format'],
    [/^Invalid (?:type|value)\.$/, 'resource.errors.invalid'],
    [/^Must be at most (?<limit>-?\d+) \(characters\)\.$/, 'resource.errors.max_characters'],
    [/^Must be at least (?<limit>-?\d+) \(characters\)\.$/, 'resource.errors.min_characters'],
    [/^Must be at most (?<limit>-?\d+) \(value\)\.$/, 'resource.errors.max_value'],
    [/^Must be at least (?<limit>-?\d+) \(value\)\.$/, 'resource.errors.min_value'],
    [/^Giá trị không hợp lệ\.$/, 'resource.errors.invalid'],
    [/^Chọn từ 1 đến 50 bản ghi\.$/, 'resource.errors.bulk'],

    [/^Chọn một tệp\.$/, 'media.errors.missing'],
    [/^Tệp trống hoặc quá lớn\.$/, 'media.errors.size'],
    [/^Loại tệp không được hỗ trợ\.$/, 'media.errors.type'],
    [/^Phần mở rộng không khớp nội dung tệp\.$/, 'media.errors.extension'],
    [/^Ảnh không hợp lệ\.$/, 'media.errors.image'],
    [/^Ảnh quá lớn\.$/, 'media.errors.pixels'],

    [/^Tối đa 100 ngôn ngữ\.$/, 'languages.errors.count'],
    [/^Mã hoặc tên ngôn ngữ không hợp lệ\.$/, 'languages.errors.locale'],
    [/^Mã quốc gia\/tiền tệ không hợp lệ\.$/, 'languages.errors.region'],
    [/^Trùng mã ngôn ngữ\.$/, 'languages.errors.duplicate'],
    [/^Chọn ngôn ngữ đang bật và đã có từ điển xuất bản\.$/, 'languages.errors.unpublished'],
    [/^Ngôn ngữ nội dung mặc định phải được bật\.$/, 'languages.errors.content_default'],
    [/^Bản xuất thuộc ngôn ngữ khác\.$/, 'languages.errors.other_locale'],
    [/^Xác nhận nguồn phải trỏ tới khoá có trong tệp nhập\.$/, 'languages.errors.confirm'],
    [/^Tham số khác nhau ở khoá (?<key>.+)$/, 'languages.errors.params'],
    [/^Khoá không tồn tại: (?<key>.+)$/, 'languages.errors.unknown_key'],
    [/^Invalid language JSON: (?<detail>.+)$/, 'languages.errors.json'],
    [/^Language JSON exceeds the (?:byte|key) limit\.$/, 'languages.errors.json_limit'],
    [/^Language tree exceeds 32 levels\.$/, 'languages.errors.depth'],
    [/^Duplicate language JSON key: (?<key>.+)$/, 'languages.errors.duplicate_key'],
    [/^(?:Invalid language key segment|Language key exceeds 512 bytes|Conflicting language path): (?<key>.+)$/, 'languages.errors.bad_key'],
];

type Text = (key: string, replace: Record<string, string>, fallback: string) => string;

/** One message per line, as the forms collect them. */
export function fieldError(raw: string, text: Text): string {
    return raw.split('\n').map(message => {
        for (const [pattern, key] of MESSAGES) {
            const found = pattern.exec(message);
            if (found) return text('admin.' + key, {...found.groups}, message);
        }
        return message;
    }).join('\n');
}
