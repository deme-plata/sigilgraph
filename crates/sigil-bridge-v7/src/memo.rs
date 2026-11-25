//! What a note paid to the vault MEANS. The payer writes the memo, so this file decides by
//! refusing anything ambiguous: a lock is only a lock when exactly one valid 0x address is named.

use alloy::primitives::Address;
use sigil_shield::flux_memo::Memo;

/// Memo the vault puts on its own change and merge outputs.
pub const CHANGE_MEMO: &str = "sigil-bridge/1 change";
/// Memo on a payout to a user.
pub const UNLOCK_MEMO: &str = "sigil-bridge/1 unlock";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Meaning {
    /// Mint to this address.
    Lock(Address),
    /// Coins that back wrapped supply which already exists (no mint).
    Backing,
    /// Our own change or merge output.
    Change,
    /// Not usable as a lock; kept for the operator to refund.
    Held(String),
}

pub fn meaning(m: &Memo, token: Address) -> Meaning {
    let text = match m {
        Memo::Text(t) => t.trim(),
        Memo::Empty => return Meaning::Held("no memo: the payment names no Polygon address".into()),
        _ => return Meaning::Held("the memo is not text".into()),
    };
    if text == CHANGE_MEMO {
        return Meaning::Change;
    }
    if text.eq_ignore_ascii_case("backing") || text.eq_ignore_ascii_case("sigil-bridge backing") {
        return Meaning::Backing;
    }
    match one_address(text) {
        Err(e) => Meaning::Held(e),
        Ok(a) if a == Address::ZERO || a == token => Meaning::Held("that address can never spend the coins".into()),
        Ok(a) => Meaning::Lock(a),
    }
}

/// Exactly one distinct `0x` + 40 hex token. A mixed-case address must pass its EIP-55 checksum
/// (that is what catches a typo); all-lower / all-upper carries no checksum and is accepted.
fn one_address(text: &str) -> Result<Address, String> {
    let mut found: Option<Address> = None;
    let words = text.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '=' | ':' | '"' | '\'' | '(' | ')' | '|'));
    for w in words {
        let Some(h) = w.strip_prefix("0x").or_else(|| w.strip_prefix("0X")) else { continue };
        if h.len() != 40 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err("the memo has a 0x… that is not a full address".into());
        }
        let mixed = h.chars().any(|c| c.is_ascii_lowercase()) && h.chars().any(|c| c.is_ascii_uppercase());
        let canon = format!("0x{h}");
        let a = if mixed {
            Address::parse_checksummed(&canon, None).map_err(|_| "the 0x address has a typo (its checksum does not match)".to_string())?
        } else {
            canon.to_ascii_lowercase().parse::<Address>().map_err(|_| "unreadable 0x address".to_string())?
        };
        if found.is_some_and(|f| f != a) {
            return Err("the memo names two different 0x addresses".into());
        }
        found = Some(a);
    }
    found.ok_or_else(|| "the memo names no 0x address".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    const A: &str = "0xD7cAb8075188Df9A50DC494E9bb827f96Df93936";

    fn m(s: &str) -> Meaning {
        meaning(&Memo::text(s).unwrap(), "0x3FCED760b0DE6d57F96835C6110b1227941Ec2e9".parse().unwrap())
    }

    #[test]
    fn a_lock_names_exactly_one_address() {
        let lower = A.to_ascii_lowercase();
        let want = Meaning::Lock(lower.parse().unwrap());
        assert_eq!(m(&lower), want);
        assert_eq!(m(&format!("  {lower} \n")), want);
        assert_eq!(m(&format!("bridge-lock/1 chain=137 to={lower}")), want);
        assert_eq!(m(&format!("{lower} again {lower}")), want, "the same address twice is not ambiguous");
        assert!(matches!(m(&format!("{lower} 0x1111111111111111111111111111111111111111")), Meaning::Held(_)));
        assert!(matches!(m("hello"), Meaning::Held(_)));
        assert!(matches!(m(&lower[..40]), Meaning::Held(_)), "a cut address is not a lock");
        assert!(matches!(m("0x0000000000000000000000000000000000000000"), Meaning::Held(_)));
        assert!(matches!(m("0x3fced760b0de6d57f96835c6110b1227941ec2e9"), Meaning::Held(_)), "never mint to the token itself");
        assert!(matches!(meaning(&Memo::Empty, Address::ZERO), Meaning::Held(_)));
    }

    #[test]
    fn a_mixed_case_address_must_pass_its_checksum() {
        let good: Address = A.to_ascii_lowercase().parse().unwrap();
        let sum = good.to_checksum(None);
        assert_eq!(m(&sum), Meaning::Lock(good));
        // flip the case of one letter: same bytes, wrong checksum = somebody mistyped
        let i = sum.char_indices().skip(2).find(|(_, c)| c.is_ascii_alphabetic()).unwrap().0;
        let c = sum.as_bytes()[i] as char;
        let f = if c.is_ascii_lowercase() { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() };
        let bad = format!("{}{f}{}", &sum[..i], &sum[i + 1..]);
        assert!(matches!(m(&bad), Meaning::Held(_)));
    }

    #[test]
    fn our_own_memos_never_mint() {
        assert_eq!(m(CHANGE_MEMO), Meaning::Change);
        assert_eq!(m("backing"), Meaning::Backing);
        assert_eq!(m("BACKING"), Meaning::Backing);
        assert!(matches!(m(&format!("backing {}", A.to_ascii_lowercase())), Meaning::Lock(_)), "an address wins: the payer asked for coins");
    }
}
