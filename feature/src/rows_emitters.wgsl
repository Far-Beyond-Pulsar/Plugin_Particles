// Particle components' placement (`helio_scene_join::Placement`): the owner's
// axes and position after the source row's words, then who the row is, so the
// pass knows a component again whichever packed row it takes. A hidden owner's
// row stays placed and says so: the pass empties the effect and lets it go on
// when the owner shows again.
const INSTANCE_AXES_WORD: u32 = 24u;
const INSTANCE_ROW_WORD: u32 = 36u;

fn placement_write(row: u32, output: u32) {
    let owner = owners[row].owner_index;
    let t = transforms[owner];
    let r = object_rotation(t);
    let p = placed_position(t);
    for (var i = 0u; i < 3u; i++) {
        let at = output + INSTANCE_AXES_WORD + i * 4u;
        rows_out[at] = bitcast<u32>(r[i].x);
        rows_out[at + 1u] = bitcast<u32>(r[i].y);
        rows_out[at + 2u] = bitcast<u32>(r[i].z);
        rows_out[at + 3u] = bitcast<u32>(p[i]);
    }
    rows_out[output + INSTANCE_ROW_WORD] = row;
    rows_out[output + INSTANCE_ROW_WORD + 1u] = select(0u, generations[row], row < arrayLength(&generations));
    rows_out[output + INSTANCE_ROW_WORD + 2u] = select(0u, hidden[owner], owner < arrayLength(&hidden));
    rows_out[output + INSTANCE_ROW_WORD + 3u] = owner_space(row);
}
