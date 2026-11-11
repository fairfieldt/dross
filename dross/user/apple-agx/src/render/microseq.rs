// SPDX-License-Identifier: GPL-2.0-or-later
//! Source-standard G14 vertex/fragment microsequences; fixed operations only.
use super::*;
fn attachments(out: &mut [u8], regions: &[Region]) -> Result<()> {
    if regions.len() > 16 {
        return Err(RenderError::Length);
    }
    for (index, region) in regions.iter().enumerate() {
        lower(*region, 1, 1)?;
        let lines = region
            .size()
            .checked_add(127)
            .ok_or(RenderError::Overflow)?
            >> 7;
        let lines = u32::try_from(lines).map_err(|_| RenderError::Overflow)?;
        let mut w = W(out);
        w.u64(index * 16, addr(*region, 0)?);
        w.u32(index * 16 + 8, lines);
        w.u16(index * 16 + 12, 0x17);
        w.u16(index * 16 + 14, 1);
    }
    W(out).u32(0x100, regions.len() as u32);
    Ok(())
}
fn timestamp(out: &mut [u8], stage: Stage<'_>, begin: bool, fragment: bool) -> Result<()> {
    let (time, pointers, user, extra) = if fragment {
        use layout::fragment_run_fragment as o;
        (
            o::COMMAND_TIME,
            o::TIMESTAMP_POINTERS,
            o::USER_TIMESTAMP_POINTERS,
            o::UNK_TS,
        )
    } else {
        use layout::vertex_run_vertex as o;
        (
            o::COMMAND_TIME,
            o::TIMESTAMP_POINTERS,
            o::USER_TIMESTAMP_POINTERS,
            o::UNK_TS,
        )
    };
    // This common Timestamp layout was independently source-qualified with compute.
    let mut w = W(out);
    w.u32(0, if begin { 0x80000019 } else { 0x19 });
    w.u64(4, addr(stage.command, time)?);
    w.u64(0xc, addr(stage.command, pointers)?);
    w.u64(
        0x14,
        addr(stage.command, pointers + if begin { 0 } else { 8 })?,
    );
    w.u64(0x1c, addr(stage.queue, 0)?);
    w.u64(0x24, addr(stage.command, user)?);
    w.u64(0x2c, addr(stage.command, extra)?);
    Ok(())
}
pub(super) fn encode(
    job: &Job<'_>,
) -> Result<(
    [u8; VERTEX_MICROSEQUENCE_BYTES],
    [u8; FRAGMENT_MICROSEQUENCE_BYTES],
)> {
    let mut vertex = [0; VERTEX_MICROSEQUENCE_BYTES];
    let mut fragment = [0; FRAGMENT_MICROSEQUENCE_BYTES];
    vertex_sequence(&mut vertex, job)?;
    fragment_sequence(&mut fragment, job)?;
    Ok((vertex, fragment))
}
fn vertex_sequence(out: &mut [u8], j: &Job<'_>) -> Result<()> {
    use layout::{microseq_start_vertex as o, vertex_run_vertex as c};
    let s = j.vertex;
    let scene = j.scene;
    let mut w = W(out);
    w.u32(o::HEADER, 0x22);
    w.u64(o::TILING_PARAMS, addr(s.command, c::TILING_PARAMS)?);
    w.u64(o::JOB_PARAMS1, addr(s.command, c::JOB_PARAMS1)?);
    w.u64(o::BUFFER, addr(scene.info, 0)?);
    w.u64(o::SCENE, addr(scene.scene, 0)?);
    w.u64(o::STATS, addr(s.stats, 4)?);
    w.u64(o::WORK_QUEUE, addr(s.queue, 0)?);
    w.u32(o::VM_SLOT, j.vm.number() as u32);
    w.u32(o::UNK_38, 1);
    w.u32(o::EVENT_GENERATION, j.generation);
    w.u32(o::BUFFER_SLOT, scene.slot.number());
    w.u64(o::EVENT_SEQ, s.event_sequence);
    w.u64(o::UNK_POINTER, addr(s.command, c::UNK_POINTEE)?);
    w.u64(o::UNK_JOB_BUF, addr(s.command, c::UNK_BUF_0)?);
    w.u64(o::COUNTER, s.counter);
    w.u64(
        o::NOTIFIER_BUF,
        addr(j.notifier, crate::queue::NOTIFIER_BUFFER_OFFSET)?,
    );
    w.u32(o::UNK_178, 1); // T8112 single cluster.
    attachments(
        &mut out[o::ATTACHMENTS..o::ATTACHMENTS + layout::microseq_attachments::BYTES],
        s.attachments,
    )?;
    timestamp(&mut out[o::BYTES..o::BYTES + 0x3c], s, true, false)?;
    W(out).u32(o::BYTES + 0x3c, 0x101);
    timestamp(&mut out[o::BYTES + 0x40..o::BYTES + 0x7c], s, false, false)?;
    let final_offset = o::BYTES + 0x7c;
    let finalizer = &mut out[final_offset..final_offset + layout::microseq_finalize_vertex::BYTES];
    use layout::microseq_finalize_vertex as f;
    let mut w = W(finalizer);
    w.u32(f::HEADER, 0x23);
    w.u64(f::SCENE, addr(scene.scene, 0)?);
    w.u64(f::BUFFER, addr(scene.info, 0)?);
    w.u64(f::STATS, addr(s.stats, 4)?);
    w.u64(f::WORK_QUEUE, addr(s.queue, 0)?);
    w.u32(f::VM_SLOT, j.vm.number() as u32);
    w.u64(f::UNK_POINTER, addr(s.command, c::UNK_POINTEE)?);
    w.u64(f::FW_STAMP, addr(s.firmware_stamp, 0)?);
    w.u32(f::STAMP_VALUE, s.target.raw());
    w.u32(f::RESTART_BRANCH_OFFSET, (-(final_offset as i32)) as u32);
    w.u32(f::HAS_ATTACHMENTS, u32::from(!s.attachments.is_empty()));
    W(out).u32(final_offset + f::BYTES, 0x40000018);
    Ok(())
}
fn fragment_sequence(out: &mut [u8], j: &Job<'_>) -> Result<()> {
    use layout::{fragment_run_fragment as c, microseq_start_fragment as o};
    let s = j.fragment;
    let scene = j.scene;
    let mut w = W(out);
    w.u32(o::HEADER, 0x24);
    w.u64(o::JOB_PARAMS2, addr(s.command, c::JOB_PARAMS2)?);
    w.u64(o::JOB_PARAMS1, addr(s.command, c::JOB_PARAMS1)?);
    w.u64(o::SCENE, addr(scene.scene, 0)?);
    w.u64(o::STATS, addr(s.stats, 8)?);
    w.u64(o::BUSY_FLAG, addr(s.command, c::BUSY_FLAG)?);
    w.u64(
        o::TVB_OVERFLOW_COUNT,
        addr(s.command, c::TVB_OVERFLOW_COUNT)?,
    );
    w.u64(o::UNK_POINTER, addr(s.command, c::UNK_POINTEE)?);
    w.u64(o::WORK_QUEUE, addr(s.queue, 0)?);
    w.u64(o::WORK_ITEM, addr(s.command, 0)?);
    w.u32(o::VM_SLOT, j.vm.number() as u32);
    w.u32(o::UNK_50, 1);
    w.u32(o::EVENT_GENERATION, j.generation);
    w.u32(o::BUFFER_SLOT, scene.slot.number());
    w.u64(o::EVENT_SEQ, s.event_sequence);
    w.u64(o::UNK_758_FLAG, addr(s.command, c::UNK_758_FLAG)?);
    w.u64(o::UNK_JOB_BUF, addr(s.command, c::UNK_BUF_0)?);
    w.u64(o::COUNTER, s.counter);
    w.u64(
        o::NOTIFIER_BUF,
        addr(j.notifier, crate::queue::NOTIFIER_BUFFER_OFFSET)?,
    );
    attachments(
        &mut out[o::ATTACHMENTS..o::ATTACHMENTS + layout::microseq_attachments::BYTES],
        s.attachments,
    )?;
    timestamp(&mut out[o::BYTES..o::BYTES + 0x3c], s, true, true)?;
    W(out).u32(o::BYTES + 0x3c, 0x10001);
    timestamp(&mut out[o::BYTES + 0x40..o::BYTES + 0x7c], s, false, true)?;
    let final_offset = o::BYTES + 0x7c;
    let finalizer =
        &mut out[final_offset..final_offset + layout::microseq_finalize_fragment::BYTES];
    use layout::microseq_finalize_fragment as f;
    let mut w = W(finalizer);
    w.u32(f::HEADER, 0x25);
    w.u64(f::FW_STAMP, addr(s.firmware_stamp, 0)?);
    w.u32(f::STAMP_VALUE, s.target.raw());
    w.u64(f::SCENE, addr(scene.scene, 0)?);
    w.u64(f::BUFFER, addr(scene.info, 0)?);
    w.u64(f::UNK_2C, 1);
    w.u64(f::STATS, addr(s.stats, 8)?);
    w.u64(f::UNK_POINTER, addr(s.command, c::UNK_POINTEE)?);
    w.u64(f::BUSY_FLAG, addr(s.command, c::BUSY_FLAG)?);
    w.u64(f::WORK_QUEUE, addr(s.queue, 0)?);
    w.u64(f::WORK_ITEM, addr(s.command, 0)?);
    w.u32(f::VM_SLOT, j.vm.number() as u32);
    w.u64(f::UNK_758_FLAG, addr(s.command, c::UNK_758_FLAG)?);
    w.u32(f::RESTART_BRANCH_OFFSET, (-(final_offset as i32)) as u32);
    w.u32(f::HAS_ATTACHMENTS, u32::from(!s.attachments.is_empty()));
    W(out).u32(final_offset + f::BYTES, 0x40000018);
    Ok(())
}
