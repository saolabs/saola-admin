/** Bản ghi JSON tự do từ server (branding, account, trang…); dùng thay `any` trần khi chưa có hình dạng cố định. */
export type Row = Record<string, any>;

/** Mục điều hướng của shell: `key` định danh, `children` là mục con; trường khác do trang chủ định. */
export interface NavItem {
    key: string;
    children?: NavItem[];
    active?: boolean;
    open?: boolean;
    [key: string]: any;
}
