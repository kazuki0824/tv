// 対応表の出典と著作権表記は ../../codegen/jis_x0213.rs を参照する。
// 第1面、第2面の行索引、第2面の割当済み行、旧JISの割当ビット列の順に格納する。
fn map_jis_kanji(set: KanjiSet, first: u8, second: u8) -> Option<&'static str> {
    const SIDE: usize = 94;
    const CELL_BYTES: usize = 6;
    const ROW_BYTES: usize = SIDE * CELL_BYTES;
    const PLANE1_BYTES: usize = SIDE * ROW_BYTES;
    const PLANE2_START: usize = PLANE1_BYTES + SIDE;
    const LEGACY_MASK_START: usize = PLANE2_START + 26 * ROW_BYTES;
    const LEGACY_MASK_BYTES: usize = (SIDE * SIDE).div_ceil(8);
    const TABLE: &[u8; LEGACY_MASK_START + LEGACY_MASK_BYTES] =
        include_bytes!("arib_jis_x0213.bin");

    if !(0x21..=0x7e).contains(&first) || !(0x21..=0x7e).contains(&second) {
        return None;
    }
    let row = usize::from(first - 0x21);
    let column = usize::from(second - 0x21);
    let cell = row * SIDE + column;
    let position = match set {
        KanjiSet::Legacy if TABLE[LEGACY_MASK_START + cell / 8] & (1 << (cell % 8)) == 0 => {
            return None;
        }
        KanjiSet::Legacy | KanjiSet::Plane1 => cell * CELL_BYTES,
        KanjiSet::Plane2 => {
            let index = TABLE[PLANE1_BYTES + row];
            if index == u8::MAX {
                return None;
            }
            PLANE2_START + usize::from(index) * ROW_BYTES + column * CELL_BYTES
        }
    };
    let cell = &TABLE[position..position + CELL_BYTES];
    let end = cell
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(CELL_BYTES);
    if end == 0 {
        return None;
    }
    std::str::from_utf8(&cell[..end]).ok()
}
