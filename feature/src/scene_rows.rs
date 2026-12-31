//! Particle components' scene rows (a row join, see
//! `helio_scene_join::RowJoin`): each enabled one with its owner's axes and
//! position and its own identity, packed into
//! [`crate::MAX_PARTICLE_INSTANCES`] rows (`rows_emitters.wgsl`); and the
//! scene's colliders their particles meet (`helio_frame_api::collision`).
use helio_frame_api::collision;
use helio_scene_join::{BufferKey, Placement, RowJoin, RowJoinKeys, RowTable};

const PLACEMENT: Placement =
    Placement::new("corona_emitters", include_str!("rows_emitters.wgsl"))
        .from_owner()
        .spaced();

/// The word a source row is gated on ([`crate::ParticleInstanceRow::flags`]).
const FLAGS_WORD: u32 = 0;

/// The components' row join, from the source rows at `sources`
/// ([`crate::SOURCE_WORDS`] words each).
pub fn scene_rows(device: &wgpu::Device, keys: RowJoinKeys, sources: BufferKey) -> RowJoin {
    let row_words = (std::mem::size_of::<crate::ParticleInstanceRow>() / 4) as u32;
    RowJoin::new(
        device,
        "CoronaRows",
        keys,
        vec![
            RowTable::new(
                "Corona Rows Emitters",
                crate::CORONA_EMITTERS.key(),
                sources,
                u64::from(crate::SOURCE_WORDS) * 4,
                row_words,
                0,
            )
            .placed_by(PLACEMENT)
            .packed(crate::MAX_PARTICLE_INSTANCES)
            .gated_on_bits(FLAGS_WORD, crate::instance_flags::LIVE),
            collision::table(
                "Corona Rows Colliders",
                crate::PARTICLE_COLLIDERS.key(),
                collision::effects::POINT_SIMULATIONS,
                crate::MAX_PARTICLE_COLLIDERS,
            ),
        ],
    )
}
