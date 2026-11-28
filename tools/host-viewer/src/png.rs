//! Minimal PNG writer: 8-bit indexed (palette) or RGB, zlib via miniz_oxide.

fn crc32(chunks: &[&[u8]]) -> u32 {
    let mut table = [0u32; 256];
    for (i, t) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *t = c;
    }
    let mut c = !0u32;
    for d in chunks {
        for &b in *d {
            c = table[((c ^ u32::from(b)) & 0xFF) as usize] ^ (c >> 8);
        }
    }
    !c
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(&[kind, data]).to_be_bytes());
}

fn encode(w: u32, h: u32, color_type: u8, bpp: usize, rows: &[u8], plte: Option<&[u8]>) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, color_type, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    if let Some(p) = plte {
        chunk(&mut out, b"PLTE", p);
    }
    let stride = w as usize * bpp;
    let mut raw = Vec::with_capacity((stride + 1) * h as usize);
    for row in rows.chunks(stride) {
        raw.push(0); // filter: none (indexed images compress best unfiltered)
        raw.extend_from_slice(row);
    }
    chunk(
        &mut out,
        b"IDAT",
        &miniz_oxide::deflate::compress_to_vec_zlib(&raw, 9),
    );
    chunk(&mut out, b"IEND", &[]);
    out
}

/// 8-bit palette-indexed image. `palette` holds 256 RGB triples.
pub fn indexed(w: u32, h: u32, pixels: &[u8], palette: &[[u8; 3]; 256]) -> Vec<u8> {
    let plte: Vec<u8> = palette.iter().flatten().copied().collect();
    encode(w, h, 3, 1, pixels, Some(&plte))
}

/// 8-bit RGB image, `pixels` = `w * h` RGB triples.
pub fn rgb(w: u32, h: u32, pixels: &[[u8; 3]]) -> Vec<u8> {
    let flat: Vec<u8> = pixels.iter().flatten().copied().collect();
    encode(w, h, 2, 3, &flat, None)
}

#[cfg(test)]
mod tests {
    #[test]
    fn crc_matches_reference() {
        assert_eq!(super::crc32(&[b"IEND"]), 0xAE42_6082);
    }
}
