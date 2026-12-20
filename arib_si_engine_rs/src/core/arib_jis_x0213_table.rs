// Generated mapping source and attribution: ../../codegen/jis_x0213.rs.
// Zero-padded UTF-8 cells: plane 1, a plane 2 row index, then the occupied rows of plane 2.
fn map_jis_x0213(plane: usize, first: u8, second: u8) -> &'static str {
    const SIDE: usize = 94;
    const CELL_BYTES: usize = 6;
    const ROW_BYTES: usize = SIDE * CELL_BYTES;
    const PLANE1_BYTES: usize = SIDE * ROW_BYTES;
    const PLANE2_START: usize = PLANE1_BYTES + SIDE;
    const TABLE: &[u8; PLANE2_START + 26 * ROW_BYTES] = include_bytes!("arib_jis_x0213.bin");

    if !(0x21..=0x7e).contains(&first) || !(0x21..=0x7e).contains(&second) {
        return "�";
    }
    let row = usize::from(first - 0x21);
    let row_start = if plane == 0 {
        row * ROW_BYTES
    } else {
        let index = TABLE[PLANE1_BYTES + row];
        if index == u8::MAX {
            return "�";
        }
        PLANE2_START + usize::from(index) * ROW_BYTES
    };
    let position = row_start + usize::from(second - 0x21) * CELL_BYTES;
    let cell = &TABLE[position..position + CELL_BYTES];
    let end = cell
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(CELL_BYTES);
    if end == 0 {
        return "�";
    }
    std::str::from_utf8(&cell[..end]).unwrap_or("�")
}
