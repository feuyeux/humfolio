#![forbid(unsafe_code)]

//! Embedded Humfolio brand icon assets (Nano Banana 3) and zero-dependency offline data URI helper.

/// 128×128 transparent RGBA PNG icon embedded directly in the desktop binary for offline rendering.
pub const APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/humfolio-icon-128.png");

/// Returns a local `data:image/png;base64,...` URI for the topbar logo (`I-09`: zero remote fetch).
pub fn topbar_logo_data_uri() -> String {
    let mut uri = String::with_capacity(22 + APP_ICON_PNG.len().div_ceil(3) * 4);
    uri.push_str("data:image/png;base64,");
    encode_base64_into(APP_ICON_PNG, &mut uri);
    uri
}

fn encode_base64_into(input: &[u8], out: &mut String) {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (chunks, rem) = input.as_chunks::<3>();
    for &[a, b, c] in chunks {
        let n = (usize::from(a) << 16) | (usize::from(b) << 8) | usize::from(c);
        push_table_char(out, TABLE, (n >> 18) & 0x3f);
        push_table_char(out, TABLE, (n >> 12) & 0x3f);
        push_table_char(out, TABLE, (n >> 6) & 0x3f);
        push_table_char(out, TABLE, n & 0x3f);
    }
    match *rem {
        [a] => {
            let n = usize::from(a) << 16;
            push_table_char(out, TABLE, (n >> 18) & 0x3f);
            push_table_char(out, TABLE, (n >> 12) & 0x3f);
            out.push_str("==");
        }
        [a, b] => {
            let n = (usize::from(a) << 16) | (usize::from(b) << 8);
            push_table_char(out, TABLE, (n >> 18) & 0x3f);
            push_table_char(out, TABLE, (n >> 12) & 0x3f);
            push_table_char(out, TABLE, (n >> 6) & 0x3f);
            out.push('=');
        }
        _ => {}
    }
}

fn push_table_char(out: &mut String, table: &[u8; 64], idx: usize) {
    if let Some(&byte) = table.get(idx) {
        out.push(char::from(byte));
    }
}
