//! The books, and the rule: **what is owed may never exceed what the vault holds.**
//!
//! Owed = every wrapped coin on Polygon (including coins minted before this bridge existed) +
//! burns seen but not yet paid + deposits received but not yet minted + deposits held for refund.
//! Minting moves an amount from "received" to "wrapped", so it never changes what is owed; what
//! stops a mint is owing more than the vault holds in the first place.

use crate::SHIFT;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Books {
    /// Unspent, final vault notes (glyphs).
    pub vault: u128,
    /// `totalSupply` on Polygon (18-dp base units).
    pub supply_wei: u128,
    pub unpaid_burns: u128,
    pub unminted_locks: u128,
    pub held: u128,
}

impl Books {
    /// Wrapped supply in glyphs, rounded UP: a fraction of a glyph is still a claim.
    pub fn supply(&self) -> u128 {
        self.supply_wei.div_ceil(SHIFT)
    }
    pub fn owed(&self) -> u128 {
        self.supply() + self.unpaid_burns + self.unminted_locks + self.held
    }
    /// Positive: coins beyond what is owed. Negative: what is missing.
    pub fn surplus(&self) -> i128 {
        self.vault as i128 - self.owed() as i128
    }
}

#[derive(Debug, Clone)]
pub struct Caps {
    pub min_lock: u128,
    pub per_lock: u128,
    /// Minted here minus burned here, at most this much outstanding.
    pub outstanding: u128,
    pub per_day: u128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MintDecision {
    Mint,
    /// Try again later.
    Wait(String),
    /// Will never mint; goes to the refund list.
    Hold(String),
}

/// `x` must already be counted in `books.unminted_locks`.
pub fn decide_mint(x: u128, books: &Books, caps: &Caps, outstanding: u128, minted_24h: u128) -> MintDecision {
    use crate::fmt_sigil as f;
    if x < caps.min_lock {
        return MintDecision::Hold(format!("below the {} SIGIL minimum", f(caps.min_lock)));
    }
    if x > caps.per_lock {
        return MintDecision::Hold(format!("above the {} SIGIL limit per transfer", f(caps.per_lock)));
    }
    let s = books.surplus();
    if s < 0 {
        return MintDecision::Wait(format!("the vault is {} SIGIL short of what is owed; nothing is minted until it is covered", f(s.unsigned_abs())));
    }
    if outstanding + x > caps.outstanding {
        return MintDecision::Wait(format!("the bridge limit of {} SIGIL outstanding is reached", f(caps.outstanding)));
    }
    if minted_24h + x > caps.per_day {
        return MintDecision::Wait(format!("the limit of {} SIGIL per 24 hours is reached", f(caps.per_day)));
    }
    MintDecision::Mint
}

/// `Some(why)` = pay nobody now: the vault holds less than is owed.
pub fn may_pay(books: &Books) -> Option<String> {
    let s = books.surplus();
    (s < 0).then(|| format!("the vault is {} SIGIL short of what is owed; withdrawals wait so that nobody is paid with another person's coins", crate::fmt_sigil(s.unsigned_abs())))
}

/// Which notes of one pool generation to spend so that `need` (payment + fee) is covered.
/// `values` = unspent note values. Returns indices: 1, 2 or 4 notes (the sizes the chain accepts).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// Spend these; their sum covers `need`.
    Pay(Vec<usize>),
    /// Not coverable in one proof, but the money is there: merge these first.
    MergeFirst(Vec<usize>),
    NotEnough,
}

pub fn plan_inputs(values: &[u64], need: u128) -> Plan {
    let mut idx: Vec<usize> = (0..values.len()).filter(|&i| values[i] > 0).collect();
    idx.sort_by(|&a, &b| values[b].cmp(&values[a]).then(a.cmp(&b)));
    let sum = |k: usize| idx.iter().take(k).map(|&i| values[i] as u128).sum::<u128>();
    for k in [1usize, 2, 4] {
        if idx.len() >= k && sum(k) >= need {
            return Plan::Pay(idx[..k].to_vec());
        }
    }
    let total = sum(idx.len());
    if total < need || idx.len() < 3 {
        return Plan::NotEnough;
    }
    Plan::MergeFirst(idx[..if idx.len() >= 4 { 4 } else { 2 }].to_vec())
}

/// Where the next SIGIL payment takes its coins from. Notes of different generations cannot be
/// spent in one proof; every output lands in the live generation, so moving old notes collects them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Pay { epoch: u32, positions: Vec<u64> },
    /// Pay these to ourselves first (one fee), then look again.
    Merge { epoch: u32, positions: Vec<u64> },
    NotEnough,
}

/// `notes[epoch]` = (position, value) of every unspent final note.
pub fn choose_source(notes: &std::collections::BTreeMap<u32, Vec<(u64, u64)>>, need: u128) -> Source {
    let plans: Vec<(u32, Plan)> = notes.iter().map(|(e, v)| (*e, plan_inputs(&v.iter().map(|x| x.1).collect::<Vec<_>>(), need))).collect();
    let pos = |e: u32, idx: &[usize]| idx.iter().map(|&i| notes[&e][i].0).collect::<Vec<u64>>();
    for (e, p) in &plans {
        if let Plan::Pay(i) = p {
            return Source::Pay { epoch: *e, positions: pos(*e, i) };
        }
    }
    for (e, p) in &plans {
        if let Plan::MergeFirst(i) = p {
            return Source::Merge { epoch: *e, positions: pos(*e, i) };
        }
    }
    let total: u128 = notes.values().flatten().map(|x| x.1 as u128).sum();
    if total < need {
        return Source::NotEnough;
    }
    // Enough in total, spread over generations: move the oldest generation's largest notes forward.
    for (e, v) in notes {
        let mut idx: Vec<usize> = (0..v.len()).filter(|&i| v[i].1 > 0).collect();
        idx.sort_by(|&a, &b| v[b].1.cmp(&v[a].1));
        let k = [4usize, 2, 1].into_iter().find(|k| idx.len() >= *k);
        if let Some(k) = k {
            return Source::Merge { epoch: *e, positions: pos(*e, &idx[..k]) };
        }
    }
    Source::NotEnough
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ONE;

    fn caps() -> Caps {
        Caps { min_lock: ONE / 100, per_lock: 100 * ONE, outstanding: 1000 * ONE, per_day: 500 * ONE }
    }

    #[test]
    fn unbacked_supply_stops_every_mint_until_it_is_backed() {
        // Today's real state: 1,002 wrapped coins exist, the vault holds only the new 1-SIGIL lock.
        let mut b = Books { vault: ONE, supply_wei: 1002 * ONE * SHIFT, unminted_locks: ONE, ..Default::default() };
        assert_eq!(b.surplus(), -(1002 * ONE as i128));
        assert!(matches!(decide_mint(ONE, &b, &caps(), 0, 0), MintDecision::Wait(_)));
        // 1,001.9999999999 of backing is still not enough …
        b.vault += 1002 * ONE - 1;
        assert!(matches!(decide_mint(ONE, &b, &caps(), 0, 0), MintDecision::Wait(_)));
        // … the last glyph is.
        b.vault += 1;
        assert_eq!(decide_mint(ONE, &b, &caps(), 0, 0), MintDecision::Mint);
        // After the mint the books still balance: the claim moved, it did not grow.
        let after = Books { supply_wei: b.supply_wei + ONE * SHIFT, unminted_locks: 0, ..b.clone() };
        assert_eq!(after.surplus(), b.surplus());
    }

    #[test]
    fn unpaid_burns_and_held_deposits_are_owed_too() {
        let b = Books { vault: 10 * ONE, supply_wei: 5 * ONE * SHIFT, unpaid_burns: 3 * ONE, unminted_locks: ONE, held: ONE };
        assert_eq!(b.surplus(), 0);
        assert_eq!(decide_mint(ONE, &b, &caps(), 0, 0), MintDecision::Mint);
        let short = Books { held: ONE + 1, ..b };
        assert!(matches!(decide_mint(ONE, &short, &caps(), 0, 0), MintDecision::Wait(_)));
        // a fraction of a glyph of wrapped supply counts as a whole one
        let dust = Books { vault: ONE, supply_wei: ONE * SHIFT + 1, ..Default::default() };
        assert_eq!(dust.surplus(), -1);
    }

    #[test]
    fn nobody_is_paid_with_somebody_else_s_coins() {
        // 1,002 unbacked coins exist; a user's 1 SIGIL waits. A holder burns 1 unbacked coin.
        let before = Books { vault: ONE, supply_wei: 1002 * ONE * SHIFT, unminted_locks: ONE, ..Default::default() };
        let after = Books { supply_wei: 1001 * ONE * SHIFT, unpaid_burns: ONE, ..before.clone() };
        assert_eq!(after.surplus(), before.surplus(), "burning changes nothing about what is owed");
        assert!(may_pay(&after).is_some(), "the user's SIGIL is not paid out for it");
        let backed = Books { vault: 1003 * ONE, ..after };
        assert_eq!(may_pay(&backed), None);
    }

    #[test]
    fn limits_hold_or_wait_but_never_round() {
        let b = Books { vault: 10_000 * ONE, unminted_locks: 200 * ONE, ..Default::default() };
        assert!(matches!(decide_mint(ONE / 100 - 1, &b, &caps(), 0, 0), MintDecision::Hold(_)));
        assert!(matches!(decide_mint(100 * ONE + 1, &b, &caps(), 0, 0), MintDecision::Hold(_)));
        assert_eq!(decide_mint(100 * ONE, &b, &caps(), 900 * ONE, 400 * ONE), MintDecision::Mint, "exactly at both limits");
        assert!(matches!(decide_mint(100 * ONE, &b, &caps(), 900 * ONE + 1, 0), MintDecision::Wait(_)));
        assert!(matches!(decide_mint(100 * ONE, &b, &caps(), 0, 400 * ONE + 1), MintDecision::Wait(_)));
    }

    #[test]
    fn coins_spread_over_generations_are_collected_not_lost() {
        let m = |v: &[(u32, &[(u64, u64)])]| v.iter().map(|(e, n)| (*e, n.to_vec())).collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(choose_source(&m(&[(2, &[(10, 5)]), (3, &[(1, 9)])]), 9), Source::Pay { epoch: 3, positions: vec![1] });
        assert_eq!(choose_source(&m(&[(2, &[(10, 5)]), (3, &[(1, 5)])]), 9), Source::Merge { epoch: 2, positions: vec![10] });
        assert_eq!(choose_source(&m(&[(2, &[(10, 5), (11, 1)]), (3, &[(1, 5)])]), 11), Source::Merge { epoch: 2, positions: vec![10, 11] });
        assert_eq!(choose_source(&m(&[(2, &[(10, 5)]), (3, &[(1, 5)])]), 11), Source::NotEnough);
        assert_eq!(choose_source(&m(&[(2, &[(10, 0)])]), 0), Source::NotEnough, "a zero note moves nothing");
    }

    #[test]
    fn inputs_are_one_two_or_four_notes() {
        assert_eq!(plan_inputs(&[5, 9], 9), Plan::Pay(vec![1]));
        assert_eq!(plan_inputs(&[5, 9], 10), Plan::Pay(vec![1, 0]));
        assert_eq!(plan_inputs(&[4, 4, 4], 9), Plan::MergeFirst(vec![0, 1]));
        assert_eq!(plan_inputs(&[4, 4, 4, 4], 16), Plan::Pay(vec![0, 1, 2, 3]));
        assert_eq!(plan_inputs(&[4, 4, 4, 4, 4], 17), Plan::MergeFirst(vec![0, 1, 2, 3]));
        assert_eq!(plan_inputs(&[4, 4], 9), Plan::NotEnough);
        assert_eq!(plan_inputs(&[0, 0, 0, 7], 8), Plan::NotEnough, "zero notes are never spent");
        assert_eq!(plan_inputs(&[], 1), Plan::NotEnough);
    }
}
