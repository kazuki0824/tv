// Offline generator for src/core/arib_jis_x0213.bin.
// Input: https://x0213.org/codetable/jisx0213-2004-std.txt (2009-05-03).
// The mapping table is freely usable, modifiable and distributable.
// Copyright (C) 2001 earthian@tama.or.jp
// Copyright (C) 2001 I'O
// Copyright (C) 2006, 2009 Project X0213

use std::{env, fs};

const SIDE: usize = 94;
const CELL_BYTES: usize = 6;
const ROW_BYTES: usize = SIDE * CELL_BYTES;
const PLANE_BYTES: usize = SIDE * ROW_BYTES;

fn main() {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [source, destination] = args.as_slice() else {
        panic!("usage: jis_x0213 <jisx0213-2004-std.txt> <arib_jis_x0213.bin>");
    };
    let source = fs::read_to_string(source).expect("read Project X0213 mapping");
    let mut table = vec![0; 2 * PLANE_BYTES];
    let mut count = [0; 2];
    for line in source.lines().filter(|line| !line.starts_with('#')) {
        let (key, rest) = line.split_once('\t').expect("JIS position column");
        let Some(mapping) = rest
            .split_whitespace()
            .next()
            .and_then(|s| s.strip_prefix("U+"))
        else {
            continue; // Unassigned position.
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
        let index = plane * PLANE_BYTES
            + usize::from(row - 0x21) * ROW_BYTES
            + usize::from(column - 0x21) * CELL_BYTES;
        let fullwidth = rest
            .split_once("Fullwidth: U+")
            .and_then(|(_, tail)| tail.split_whitespace().next())
            .unwrap_or(mapping);
        // Preserve the existing SI presentation of these three shared JIS X 0208 symbols.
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
    // Plane 1 uses every row. Store only the occupied rows of plane 2.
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
    fs::write(destination, data).expect("write binary mapping table");
}
