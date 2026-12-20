// Offline generator for src/core/arib_jis_x0213.bin.
// Input: https://x0213.org/codetable/jisx0213-2004-std.txt (2009-05-03).
// The mapping table is freely usable, modifiable and distributable.
// Copyright (C) 2001 earthian@tama.or.jp
// Copyright (C) 2001 I'O
// Copyright (C) 2006, 2009 Project X0213

use std::{env, fs};

fn main() {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [source, destination] = args.as_slice() else {
        panic!("usage: jis_x0213 <jisx0213-2004-std.txt> <arib_jis_x0213.bin>");
    };
    let source = fs::read_to_string(source).expect("read Project X0213 mapping");
    let mut table = vec![0; 2 * 94 * 94 * 6];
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
        let index =
            (plane * 94 * 94 + usize::from(row - 0x21) * 94 + usize::from(column - 0x21)) * 6;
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
        assert!(!text.is_empty() && text.len() <= 6 && !text.contains('\0'));
        assert_eq!(table[index], 0, "duplicate JIS position {key}");
        table[index..index + text.len()].copy_from_slice(text.as_bytes());
        count[plane] += 1;
    }
    assert_eq!(count, [8797, 2436]);
    fs::write(destination, table).expect("write binary mapping table");
}
