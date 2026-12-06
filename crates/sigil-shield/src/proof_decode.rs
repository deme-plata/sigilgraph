//! Decoding a winterfell proof that arrived over the network, without the unbounded allocation.
//!
//! winterfell 0.9's `Proof::from_bytes` reads the trailing `gkr_proof: Option<Vec<u8>>` with a varint length and
//! `Vec::with_capacity(len)` BEFORE reading a byte (winter-utils 0.9.3 `ByteReader::read_many`). A proof whose GKR
//! flag is set and whose length is huge makes that allocation fail, and an allocation failure aborts the process
//! whatever the panic strategy. SIGIL proofs never carry a GKR part, so this reads the same fields with winterfell's
//! own sub-decoders (each bounds its lengths by the remaining input), refuses the GKR flag and any trailing byte, and
//! builds the `Proof` by hand. Shape checks (trace width/length, options) stay where the callers already do them.
//! Ported 2026-12-06 from Quillon QMX (`q-qmx-pq::verify::decode_proof_strict`).

use winter_air::proof::{Commitments, Context, OodFrame, Queries};
use winter_fri::FriProof;
use winterfell::{ByteReader, Deserializable, DeserializationError, Proof, SliceReader};

/// Upper bound on a wire proof (SIGIL's largest honest proof today is the K=4 merge, ~144 KB).
pub const MAX_WIRE_PROOF_BYTES: usize = 512 * 1024;

/// `Proof::from_bytes` without the unbounded allocation: the same fields, read with winterfell's own sub-decoders
/// (each bounds its lengths by the remaining input), the GKR flag refused, trailing bytes refused.
/// Shape checks (trace width/length, options) stay where the callers already do them.
pub fn decode_proof_no_gkr(bytes: &[u8]) -> Result<Proof, DeserializationError> {
    if bytes.len() > MAX_WIRE_PROOF_BYTES {
        return Err(DeserializationError::InvalidValue("proof too large".into()));
    }
    let mut r = SliceReader::new(bytes);
    let context = Context::read_from(&mut r)?;
    if context.trace_info().num_segments() != 1 {
        // SIGIL AIRs have no auxiliary segment; refusing here also keeps the Vec below bounded.
        return Err(DeserializationError::InvalidValue("unexpected auxiliary trace segment".into()));
    }
    let num_unique_queries = r.read_u8()?;
    let commitments = Commitments::read_from(&mut r)?;
    let trace_queries = vec![Queries::read_from(&mut r)?];
    let constraint_queries = Queries::read_from(&mut r)?;
    let ood_frame = OodFrame::read_from(&mut r)?;
    let fri_proof = FriProof::read_from(&mut r)?;
    let pow_nonce = r.read_u64()?;
    if r.read_bool()? {
        return Err(DeserializationError::InvalidValue("GKR proof not accepted".into()));
    }
    if r.has_more_bytes() {
        return Err(DeserializationError::InvalidValue("trailing bytes after proof".into()));
    }
    Ok(Proof {
        context,
        num_unique_queries,
        commitments,
        trace_queries,
        constraint_queries,
        ood_frame,
        fri_proof,
        pow_nonce,
        gkr_proof: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn garbage_and_empty_input_are_errors_not_panics() {
        assert!(decode_proof_no_gkr(&[]).is_err());
        assert!(decode_proof_no_gkr(&[0xff; 300]).is_err());
        assert!(decode_proof_no_gkr(&vec![0u8; MAX_WIRE_PROOF_BYTES + 1]).is_err());
    }
}
