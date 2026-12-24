/**
 * The store words its field errors in English (`src/resource/store.rs`); the form shows them in the panel language from
 * `admin.resource.errors.*`. A message or key nobody translated stays as the server sent it. `tests/field_errors.rs` keeps both in step.
 */
const MESSAGES: Array<[RegExp, string]> = [
    [/^Required\.$/, 'required'],
    [/^Already taken\.$/, 'taken'],
    [/^Invalid format\.$/, 'format'],
    [/^Invalid (?:type|value)\.$/, 'invalid'],
    [/^Must be at most (?<limit>-?\d+) \(characters\)\.$/, 'max_characters'],
    [/^Must be at least (?<limit>-?\d+) \(characters\)\.$/, 'min_characters'],
    [/^Must be at most (?<limit>-?\d+) \(value\)\.$/, 'max_value'],
    [/^Must be at least (?<limit>-?\d+) \(value\)\.$/, 'min_value'],
];

type Text = (key: string, replace: Record<string, string>, fallback: string) => string;

/** One message per line, as `ResourceManager` collects them. */
export function fieldError(raw: string, text: Text): string {
    return raw.split('\n').map(message => {
        for (const [pattern, key] of MESSAGES) {
            const found = pattern.exec(message);
            if (found) return text('admin.resource.errors.' + key, {...found.groups}, message);
        }
        return message;
    }).join('\n');
}
