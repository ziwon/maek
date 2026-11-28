//! Reassembly of one direction of a TCP connection from captured segments.

/// Bytes held back while waiting for a missing segment. A capture that lost
/// the segment never fills the gap, so past this the stream gives up its
/// place instead of buffering forever.
const MAX_EARLY: usize = 1 << 20;

/// One direction of a TCP connection, delivering its bytes in order.
#[derive(Debug, Default)]
pub(crate) struct Stream {
    /// The sequence number of the next byte to deliver, once a segment has
    /// given the stream its place.
    next: Option<u32>,
    /// Segments that arrived ahead of `next`.
    early: Vec<(u32, Vec<u8>)>,
    early_len: usize,
}

impl Stream {
    pub(crate) fn starting_at(next: u32) -> Self {
        Self {
            next: Some(next),
            ..Self::default()
        }
    }

    pub(crate) fn is_anchored(&self) -> bool {
        self.next.is_some()
    }

    /// Takes a segment and returns the bytes it makes contiguous, in order:
    /// its own new bytes and those of early segments it reaches. Returns
    /// `None` when the stream has lost its place, because it had none or
    /// because a gap stayed open too long.
    pub(crate) fn accept(&mut self, seq: u32, payload: &[u8]) -> Option<Vec<u8>> {
        let mut next = self.next?;
        let mut out = Vec::new();
        if !take(&mut next, seq, payload, &mut out) {
            if self.early_len + payload.len() > MAX_EARLY {
                *self = Self::default();
                return None;
            }
            self.early_len += payload.len();
            self.early.push((seq, payload.to_vec()));
        }
        while let Some(index) = self
            .early
            .iter()
            .position(|(seq, _)| ahead(next, *seq) <= 0)
        {
            let (seq, payload) = self.early.swap_remove(index);
            self.early_len -= payload.len();
            take(&mut next, seq, &payload, &mut out);
        }
        self.next = Some(next);
        Some(out)
    }
}

/// How far `seq` lies ahead of `next`, negative when behind, across
/// sequence number wraparound.
fn ahead(next: u32, seq: u32) -> i32 {
    seq.wrapping_sub(next) as i32
}

/// Appends the part of a segment at or after `next`. Returns false for a
/// segment that starts beyond `next`, which must wait.
fn take(next: &mut u32, seq: u32, payload: &[u8], out: &mut Vec<u8>) -> bool {
    let offset = ahead(*next, seq);
    if offset > 0 {
        return false;
    }
    let seen = offset.unsigned_abs() as usize;
    if let Some(new) = payload.get(seen..).filter(|new| !new.is_empty()) {
        out.extend_from_slice(new);
        *next = seq.wrapping_add(payload.len() as u32);
    }
    true
}
