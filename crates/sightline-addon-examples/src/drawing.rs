//! How the example renderer draws a picture. Its sharing add-on has a copy of
//! this file, as a real one has of a real renderer's code.

use ring::digest;
use serde_json::Value;

/// SHA-256, in lower case.
pub fn sha256(bytes: &[u8]) -> String {
    let sum = digest::digest(&digest::SHA256, bytes);
    sum.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// Stands for all the code that can change a picture, which is this file.
/// Both add-ons work it out in the same way, so they can tell whether they
/// have the same code.
pub fn sum() -> String {
    sha256(include_str!("drawing.rs").replace("\r\n", "\n").as_bytes())
}

/// The picture for these values, as a PNG.
pub fn picture(values: &Value) -> Option<Vec<u8>> {
    let (p, size) = (
        &values["picture"],
        values["quality"]["size"].as_f64()? as u32,
    );
    let (w, h) = (16 * size, 9 * size);
    let border = p["border"].as_f64()? as u32;
    let grey = p["grey"].as_f64()?;
    let stripes = p["pattern"] == "stripes";
    let colour: Vec<f64> = (0..3).filter_map(|n| p["colour"][n].as_f64()).collect();
    let mut rows = Vec::new();
    for y in 0..h {
        // How the row is filtered: not at all.
        rows.push(0);
        for x in 0..w {
            let edge = x.min(w - 1 - x).min(y).min(h - 1 - y) < border;
            let dark = edge || (stripes && y % 2 == 1);
            let light = if dark { 0.0 } else { grey };
            rows.extend(colour.iter().map(|c| (c * light * 255.0) as u8));
        }
    }
    (colour.len() == 3).then(|| png(w, h, &rows))
}

/// 8 bits per channel, RGB, not compressed.
fn png(w: u32, h: u32, rows: &[u8]) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |name: &[u8; 4], data: &[u8]| {
        let body = [&name[..], data].concat();
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(&body);
        out.extend(crc32(&body).to_be_bytes());
    };
    let head = [&w.to_be_bytes()[..], &h.to_be_bytes(), &[8, 2, 0, 0, 0]].concat();
    chunk(b"IHDR", &head);
    // zlib (RFC 1950) around stored blocks (RFC 1951, 3.2.4).
    let mut z = vec![0x78, 0x01];
    let mut blocks = rows.chunks(0xffff).peekable();
    while let Some(b) = blocks.next() {
        let len = b.len() as u16;
        z.push(u8::from(blocks.peek().is_none()));
        z.extend(len.to_le_bytes());
        z.extend((!len).to_le_bytes());
        z.extend(b);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in rows {
        a = (a + u32::from(x)) % 65521;
        b = (b + a) % 65521;
    }
    z.extend(((b << 16) | a).to_be_bytes());
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    out
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, &b| {
        (0..8).fold(c ^ u32::from(b), |c, _| {
            (c >> 1) ^ if c & 1 == 1 { 0xedb8_8320 } else { 0 }
        })
    })
}
