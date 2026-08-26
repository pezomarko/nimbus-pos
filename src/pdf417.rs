//! Minimal PDF417 encoder (ISO/IEC 15438) — enough for HUB3 payment barcodes.
//!
//! Byte compaction only (the HUB3 spec mandates binary mode), Reed-Solomon
//! error correction over GF(929) computed at runtime, bar patterns from
//! [`crate::pdf417_tables`] (ported from zxing, Apache-2.0). No image deps:
//! the caller gets a bool module matrix and draws it however it likes.

use crate::pdf417_tables::CODEWORD_TABLE;

/// 17-module start pattern (MSB first).
const START_PATTERN: u32 = 0x1fea8;
/// 18-module stop pattern.
const STOP_PATTERN: u32 = 0x3fa29;

/// An encoded symbol: `matrix[row][col]`, true = dark module. Every row is
/// `17 * (data_cols + 4) + 1` modules wide (start + left indicator + data +
/// right indicator + stop).
pub struct Pdf417 {
    pub rows: usize,
    pub width: usize,
    pub matrix: Vec<Vec<bool>>,
}

/// Byte compaction (5.4.3): groups of 6 bytes → 5 base-900 codewords, the
/// remainder one codeword per byte. Latch 924 when the length is a multiple
/// of 6, otherwise 901.
fn byte_compaction(data: &[u8]) -> Vec<u32> {
    let mut cw = vec![if data.len() % 6 == 0 { 924 } else { 901 }];
    let mut chunks = data.chunks_exact(6);
    for ch in &mut chunks {
        let mut v: u64 = 0;
        for &b in ch {
            v = v << 8 | u64::from(b);
        }
        let mut group = [0u32; 5];
        for slot in group.iter_mut().rev() {
            *slot = (v % 900) as u32;
            v /= 900;
        }
        cw.extend(group);
    }
    cw.extend(chunks.remainder().iter().map(|&b| u32::from(b)));
    cw
}

/// Coefficients A[0..k] of the generator polynomial g(x) = Π(x − 3^i),
/// i = 1..k, over GF(929) — A[j] is the coefficient of x^j (leading x^k
/// term omitted). Matches zxing's precomputed EC_COEFFICIENTS tables.
fn generator_coefficients(k: usize) -> Vec<u64> {
    let mut g = vec![0u64; k + 1];
    g[0] = 1;
    let mut root: u64 = 1;
    for deg in 1..=k {
        root = root * 3 % 929;
        let c = 929 - root; // multiply by (x − root)
        for j in (0..=deg).rev() {
            let lower = if j == 0 { 0 } else { g[j - 1] };
            g[j] = (lower + c * g[j]) % 929;
        }
    }
    g.truncate(k);
    g
}

/// Reed-Solomon error correction codewords (4.10), most significant first.
fn error_correction(data: &[u32], k: usize) -> Vec<u32> {
    let a = generator_coefficients(k);
    let mut e = vec![0u64; k];
    for &d in data {
        let t1 = (u64::from(d) + e[k - 1]) % 929;
        for j in (1..k).rev() {
            e[j] = (e[j - 1] + 929 - t1 * a[j] % 929) % 929;
        }
        e[0] = (929 - t1 * a[0] % 929) % 929;
    }
    (0..k).rev().map(|j| ((929 - e[j]) % 929) as u32).collect()
}

fn push_pattern(row: &mut Vec<bool>, pattern: u32, len: usize) {
    for i in (0..len).rev() {
        row.push(pattern >> i & 1 == 1);
    }
}

/// Encode `data` with the given error correction level (0-8) and number of
/// data columns (1-30). Rows are derived (3-90); errors out when the data
/// doesn't fit the symbol.
pub fn encode(data: &[u8], ec_level: u32, data_cols: usize) -> Result<Pdf417, String> {
    if !(1..=30).contains(&data_cols) || ec_level > 8 {
        return Err("PDF417: neispravni parametri".into());
    }
    let data_cw = byte_compaction(data);
    let k = 2usize << ec_level;
    let m = data_cw.len();

    // Number of rows per ISO/IEC 15438 annex Q, then pad to fill the symbol.
    let mut rows = (m + 1 + k) / data_cols + 1;
    if data_cols * rows >= m + 1 + k + data_cols {
        rows -= 1;
    }
    let rows = rows.max(3);
    if rows > 90 || m + 1 + k > 929 {
        return Err("PDF417: sadržaj prevelik za simbol".into());
    }
    let pad = data_cols * rows - k - (m + 1);

    let mut cw = Vec::with_capacity(data_cols * rows);
    cw.push((m + 1 + pad) as u32); // symbol length descriptor
    cw.extend(&data_cw);
    cw.extend(std::iter::repeat(900).take(pad));
    let ec = error_correction(&cw, k);
    cw.extend(ec);

    let width = 17 * (data_cols + 4) + 1;
    let mut matrix = Vec::with_capacity(rows);
    let mut idx = 0;
    for y in 0..rows {
        let cluster = y % 3;
        let base = 30 * (y / 3);
        let (left, right) = match cluster {
            0 => (base + (rows - 1) / 3, base + data_cols - 1),
            1 => (base + ec_level as usize * 3 + (rows - 1) % 3, base + (rows - 1) / 3),
            _ => (base + data_cols - 1, base + ec_level as usize * 3 + (rows - 1) % 3),
        };
        let mut row = Vec::with_capacity(width);
        push_pattern(&mut row, START_PATTERN, 17);
        push_pattern(&mut row, CODEWORD_TABLE[cluster][left], 17);
        for _ in 0..data_cols {
            push_pattern(&mut row, CODEWORD_TABLE[cluster][cw[idx] as usize], 17);
            idx += 1;
        }
        push_pattern(&mut row, CODEWORD_TABLE[cluster][right], 17);
        push_pattern(&mut row, STOP_PATTERN, 18);
        matrix.push(row);
    }
    Ok(Pdf417 { rows, width, matrix })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generator_matches_zxing_level_0() {
        // zxing EC_COEFFICIENTS[0]
        assert_eq!(generator_coefficients(2), vec![27, 917]);
    }

    #[test]
    fn generator_matches_zxing_level_4() {
        // zxing EC_COEFFICIENTS[4]
        let expected: Vec<u64> = vec![
            361, 575, 922, 525, 176, 586, 640, 321, 536, 742, 677, 742, 687, 284, 193, 517,
            273, 494, 263, 147, 593, 800, 571, 320, 803, 133, 231, 390, 685, 330, 63, 410,
        ];
        assert_eq!(generator_coefficients(32), expected);
    }

    #[test]
    fn byte_compaction_iso_example() {
        // ISO/IEC 15438 5.4.3 example: "alcool" (multiple of 6 → latch 924).
        assert_eq!(byte_compaction(b"alcool"), vec![924, 163, 238, 432, 766, 244]);
        // "alcoolique" (10 bytes → latch 901, 6-byte group + 4 raw bytes)
        assert_eq!(
            byte_compaction(b"alcoolique"),
            vec![901, 163, 238, 432, 766, 244, b'i' as u32, b'q' as u32, b'u' as u32, b'e' as u32]
        );
    }

    #[test]
    fn symbol_geometry() {
        let sym = encode(b"HRVHUB30\nEUR\n", 4, 9).unwrap();
        assert_eq!(sym.width, 17 * 13 + 1);
        assert!(sym.rows >= 3);
        for row in &sym.matrix {
            assert_eq!(row.len(), sym.width);
            assert!(row[0]); // start pattern begins with a bar
            assert!(row[sym.width - 1]); // stop pattern ends with the final bar
        }
    }
}
