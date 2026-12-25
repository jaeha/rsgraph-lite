//! The application icon, rasterised from signed distance functions so no image files are needed.

/// RGBA pixels of a `size`×`size` icon, laid out on Apple's icon grid (an 80% rounded square).
pub fn rgba(size: u32) -> Vec<u8> {
    let s = size as f32;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    // Positions in units of the icon (0..1).
    let nodes = [(0.34, 0.36, 0.085), (0.67, 0.31, 0.07), (0.62, 0.66, 0.095), (0.33, 0.67, 0.06)];
    let edges = [(0, 1), (1, 2), (2, 3), (3, 0), (0, 2)];
    for py in 0..size {
        for px in 0..size {
            let (x, y) = ((px as f32 + 0.5) / s, (py as f32 + 0.5) / s);
            let aa = 1.0 / s;
            // Body: rounded square with a margin, as macOS icons have, over a soft shadow.
            let (m, r) = (0.1, 0.18);
            let rounded = |y: f32| {
                let qx = (x - 0.5).abs() - (0.5 - m - r);
                let qy = (y - 0.5).abs() - (0.5 - m - r);
                qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
            };
            let body = rounded(y);
            let shadow = (1.0 - (rounded(y - 0.012) / 0.03).clamp(0.0, 1.0)) * 0.35;
            let inside = (0.5 - body / aa).clamp(0.0, 1.0);
            // Light green at the top to deeper green at the bottom, after the system green.
            let (top, bottom) = ([0.30, 0.82, 0.42], [0.09, 0.58, 0.27]);
            let mut col: [f32; 3] = std::array::from_fn(|i| top[i] + (bottom[i] - top[i]) * y);
            // Edges, then nodes, in white.
            let mut ink = 0.0f32;
            for (a, b) in edges {
                let (ax, ay, _) = nodes[a];
                let (bx, by, _) = nodes[b];
                let (dx, dy) = (bx - ax, by - ay);
                let h = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
                let d = (x - ax - dx * h).hypot(y - ay - dy * h) - 0.018;
                ink = ink.max((0.5 - d / aa).clamp(0.0, 1.0) * 0.85);
            }
            for (nx, ny, nr) in nodes {
                let d = (x - nx).hypot(y - ny) - nr;
                ink = ink.max((0.5 - d / aa).clamp(0.0, 1.0));
            }
            for c in &mut col {
                *c += (1.0 - *c) * ink;
            }
            // Premultiplied body over the black shadow.
            let c = [col[0] * inside, col[1] * inside, col[2] * inside, inside + shadow * (1.0 - inside)];
            // Store as straight alpha.
            let a = c[3].max(1e-6);
            let unpremul = |v: f32| ((v / a).clamp(0.0, 1.0) * 255.0).round() as u8;
            out.extend([unpremul(c[0]), unpremul(c[1]), unpremul(c[2]), (c[3] * 255.0).round() as u8]);
        }
    }
    out
}

/// Writes the icon as an uncompressed PNG (used by the bundling script).
pub fn write_png(path: &std::path::Path, size: u32) -> std::io::Result<()> {
    let pixels = rgba(size);
    let mut raw = Vec::with_capacity(pixels.len() + size as usize);
    for row in pixels.chunks(size as usize * 4) {
        raw.push(0);
        raw.extend(row);
    }
    // zlib stream made of stored (uncompressed) blocks.
    let mut z = vec![0x78, 0x01];
    let mut chunks = raw.chunks(65535).peekable();
    while let Some(c) = chunks.next() {
        z.push(u8::from(chunks.peek().is_none()));
        z.extend((c.len() as u16).to_le_bytes());
        z.extend((!(c.len() as u16)).to_le_bytes());
        z.extend(c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + u32::from(x)) % 65521;
        b = (b + a) % 65521;
    }
    z.extend(((b << 16) | a).to_be_bytes());

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], data: &[u8]| {
        png.extend((data.len() as u32).to_be_bytes());
        let start = png.len();
        png.extend(kind);
        png.extend(data);
        let crc = crc32(&png[start..]);
        png.extend(crc.to_be_bytes());
    };
    let mut ihdr = Vec::new();
    ihdr.extend(size.to_be_bytes());
    ihdr.extend(size.to_be_bytes());
    ihdr.extend([8, 6, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    std::fs::write(path, png)
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}
