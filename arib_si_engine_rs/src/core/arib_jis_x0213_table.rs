// Generated mapping source and attribution: ../../codegen/jis_x0213.rs.
// Each JIS position is a zero-padded UTF-8 cell, in row/column order for each plane.
fn map_jis_x0213(plane: usize, first: u8, second: u8) -> &'static str {
    const SIDE: usize = 94;
    const CELL_BYTES: usize = 6;
    const TABLE: &[u8; 2 * SIDE * SIDE * CELL_BYTES] = include_bytes!("arib_jis_x0213.bin");

    if !(0x21..=0x7e).contains(&first) || !(0x21..=0x7e).contains(&second) {
        return "�";
    }
    let position =
        plane * SIDE * SIDE + usize::from(first - 0x21) * SIDE + usize::from(second - 0x21);
    let cell = &TABLE[position * CELL_BYTES..(position + 1) * CELL_BYTES];
    let end = cell
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(CELL_BYTES);
    if end == 0 {
        return "�";
    }
    std::str::from_utf8(&cell[..end]).unwrap_or("�")
}
