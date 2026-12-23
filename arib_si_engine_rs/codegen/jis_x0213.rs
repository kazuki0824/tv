// src/core/arib_jis_x0213.bin をオフラインで生成する。
// 出典: https://x0213.org/codetable/jisx0213-2004-std.txt（2009-05-03）。
// この対応表は自由に使用、変更、配布できる。
// Copyright (C) 2001 earthian@tama.or.jp
// Copyright (C) 2001 I'O
// Copyright (C) 2006, 2009 Project X0213

use std::{env, fs};

const SIDE: usize = 94;
const CELL_BYTES: usize = 6;
const ROW_BYTES: usize = SIDE * CELL_BYTES;
const PLANE_BYTES: usize = SIDE * ROW_BYTES;
const LEGACY_MASK_BYTES: usize = (SIDE * SIDE).div_ceil(8);

fn main() {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [source, destination] = args.as_slice() else {
        panic!("usage: jis_x0213 <jisx0213-2004-std.txt> <arib_jis_x0213.bin>");
    };
    let source = fs::read_to_string(source).expect("read Project X0213 mapping");
    let mut table = vec![0; 2 * PLANE_BYTES];
    let mut legacy_mask = [0u8; LEGACY_MASK_BYTES];
    let mut count = [0; 2];
    for line in source.lines().filter(|line| !line.starts_with('#')) {
        let (key, rest) = line.split_once('\t').expect("JIS position column");
        let Some(mapping) = rest
            .split_whitespace()
            .next()
            .and_then(|s| s.strip_prefix("U+"))
        else {
            continue; // 未割当の符号位置。
        };
        let (plane, position) = key.split_once('-').expect("plane and GL position");
        let plane = match plane {
            "3" => 0,
            "4" => 1,
            _ => panic!("invalid plane {plane}"),
        };
        let position = u16::from_str_radix(position, 16).expect("JIS position");
        let [row, column] = position.to_be_bytes();
        assert!((0x21..=0x7e).contains(&row) && (0x21..=0x7e).contains(&column));
        let cell = usize::from(row - 0x21) * SIDE + usize::from(column - 0x21);
        let index = plane * PLANE_BYTES + cell * CELL_BYTES;
        // 第1面の割当のうち、JIS X 0213で追加した区点を旧JISの割当から除く。
        if plane == 0
            && !rest
                .split_ascii_whitespace()
                .any(|note| matches!(note, "[2000]" | "[2004]"))
        {
            legacy_mask[cell / 8] |= 1 << (cell % 8);
        }
        let fullwidth = rest
            .split_once("Fullwidth: U+")
            .and_then(|(_, tail)| tail.split_whitespace().next())
            .unwrap_or(mapping);
        // JIS X 0208 と共通するこの3記号は、SIでの既存の表示を維持する。
        let scalars = match (plane, position) {
            (0, 0x2131) => "FFE3",
            (0, 0x213d) => "2015",
            (0, 0x216f) => "FFE5",
            _ => fullwidth,
        };
        let text: String = scalars
            .split('+')
            .map(|scalar| {
                char::from_u32(u32::from_str_radix(scalar, 16).expect("Unicode value"))
                    .expect("Unicode scalar")
            })
            .collect();
        assert!(!text.is_empty() && text.len() <= CELL_BYTES && !text.contains('\0'));
        assert_eq!(table[index], 0, "duplicate JIS position {key}");
        table[index..index + text.len()].copy_from_slice(text.as_bytes());
        count[plane] += 1;
    }
    assert_eq!(count, [8797, 2436]);
    assert_eq!(
        legacy_mask
            .iter()
            .map(|byte| byte.count_ones())
            .sum::<u32>(),
        6879
    );
    // 第1面は全行を使い、第2面は割当済みの行だけを格納する。
    let (plane1, plane2) = table.split_at(PLANE_BYTES);
    let mut plane2_index = [u8::MAX; SIDE];
    let mut rows = Vec::new();
    for (row, cells) in plane2.chunks_exact(ROW_BYTES).enumerate() {
        if cells.iter().any(|&byte| byte != 0) {
            plane2_index[row] = (rows.len() / ROW_BYTES) as u8;
            rows.extend_from_slice(cells);
        }
    }
    assert_eq!(rows.len(), 26 * ROW_BYTES);
    let mut data = plane1.to_vec();
    data.extend_from_slice(&plane2_index);
    data.extend(rows);
    data.extend_from_slice(&legacy_mask);
    fs::write(destination, data).expect("write binary mapping table");
}
