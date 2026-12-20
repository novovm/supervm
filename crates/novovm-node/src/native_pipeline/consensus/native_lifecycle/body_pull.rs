//! A body hash binds the complete canonical input. Group ordinary pulls
//! within the current consensus context, independent of NUAP hints. A typed successor claim has its own recovery owner.
use std::collections::BTreeMap;

type Id = [u8; 32];

pub(super) enum Request<T> {
    Successor(T),
    Awaiting(Id),
    InFlight(Id),
    Confirmed,
    // Only one reply object can defer rotation for this source and body.
    Ordinary(Option<(Id, usize)>),
    // A measured increase on the same live assembly can bridge one flat
    // sample. An unchanged count can spend this edge, never renew it.
    Advancing(Id, usize),
}

impl<T: Copy> Request<T> {
    pub(super) fn claim(&self) -> Option<T> {
        match self {
            Self::Successor(context) => Some(*context),
            Self::Ordinary(_)
            | Self::Advancing(..)
            | Self::Awaiting(_)
            | Self::InFlight(_)
            | Self::Confirmed => None,
        }
    }
}

// Only an exact peer and request fragment completion counts. A transport
// ACK is one progress edge, never a claim that the response body exists.
pub(super) fn confirm_request<T>(
    requested: &mut BTreeMap<(Id, Id), Request<T>>,
    source: Id,
    fragment: Id,
) {
    for (_, request) in requested.range_mut((source, [0; 32])..=(source, [255; 32])) {
        if matches!(request, Request::Awaiting(id) | Request::InFlight(id) if *id == fragment) {
            *request = Request::Confirmed;
            break;
        }
    }
}

pub(super) fn schedule<T>(
    missing: &[(Id, Id)],
    requested: &mut BTreeMap<(Id, Id), Request<T>>,
    repair_due: bool,
    admitted: impl Fn(Id, Id) -> bool,
    progress: impl Fn(Id) -> Option<(Id, usize)>,
) -> Vec<(Id, Vec<Id>)> {
    let mut groups = Vec::<(Id, Vec<Id>)>::new();
    for &(source, id) in missing {
        if matches!(requested.get(&(source, id)), Some(Request::Successor(_))) {
            continue;
        }
        if let Some((_, sources)) = groups.iter_mut().find(|(key, _)| *key == id) {
            sources.push(source);
            continue;
        }
        groups.push((id, vec![source]));
    }
    groups.retain_mut(|(id, sources)| {
        if let Some(previous) = sources
            .iter()
            .position(|s| requested.contains_key(&(*s, *id)))
        {
            if !repair_due {
                return false;
            }
            let owner = sources[previous];
            let key = (owner, *id);
            // A decision query tick is not evidence of a stalled reply.
            // Only consider unambiguous demand. Different fragments, regressing
            // progress, an expired assembly or a lost session release the
            // source on this tick. This never authorizes a body or a vote.
            if missing.iter().all(|(p, b)| *p != owner || b == id) {
                let request = requested.get_mut(&key).expect("selected request");
                let confirmed = matches!(request, Request::Confirmed);
                // A repair tick can fall between authenticated lane admission
                // and the first return packet. Count that exact edge once.
                // Preserve the fragment for DONE, but never renew the edge
                // just because a queued transport job still exists.
                if let Request::Awaiting(fragment) = *request {
                    if admitted(owner, fragment) {
                        if let Some(sample) = progress(owner) {
                            *request = Request::Ordinary(Some(sample));
                        } else {
                            *request = Request::InFlight(fragment);
                        }
                        return false;
                    }
                }
                if confirmed || matches!(request, Request::Awaiting(_) | Request::InFlight(_)) {
                    *request = Request::Ordinary(None);
                }
                if let Some(sample @ (fragment, count)) = progress(owner) {
                    match *request {
                        Request::Ordinary(None) => {
                            *request = Request::Ordinary(Some(sample));
                            return false;
                        }
                        Request::Ordinary(Some((old, n))) | Request::Advancing(old, n)
                            if old == fragment && count > n =>
                        {
                            *request = Request::Advancing(fragment, count);
                            return false;
                        }
                        Request::Advancing(old, n) if (old, n) == sample => {
                            *request = Request::Ordinary(Some(sample));
                            return false;
                        }
                        _ => {}
                    }
                }
                // The request itself just arrived. Consume this edge once,
                // without resetting the periodic clock or the repair TTL.
                if confirmed {
                    return false;
                }
            }
            requested.remove(&key);
            // Use the next authenticated offer on repair. Keep all remaining
            // sources for immediate fallback when the first queue is full.
            sources.rotate_left(previous + 1);
        }
        true
    });
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schedule<T>(
        missing: &[(Id, Id)],
        requested: &mut BTreeMap<(Id, Id), Request<T>>,
        due: bool,
        progress: impl Fn(Id) -> Option<(Id, usize)>,
    ) -> Vec<(Id, Vec<Id>)> {
        super::schedule(missing, requested, due, |_, _| false, progress)
    }

    #[test]
    fn admission_is_consumed_once_and_does_not_mask_stall_or_disconnect() {
        let (a, b, x, f) = ([1; 32], [2; 32], [3; 32], [4; 32]);
        let offers = [(a, x), (b, x)];
        let mut held = BTreeMap::from([((a, x), Request::<u8>::Awaiting(f))]);
        let active = |peer, fragment| peer == a && fragment == f;
        assert!(super::schedule(&offers, &mut held, true, active, |_| None).is_empty());
        assert_eq!(
            super::schedule(&offers, &mut held, true, active, |_| None),
            vec![(x, vec![b, a])]
        );
        held.insert((a, x), Request::Awaiting(f));
        assert_eq!(
            schedule(&offers, &mut held, true, |_| None),
            vec![(x, vec![b, a])]
        );
        held.insert((a, x), Request::Awaiting(f));
        assert!(super::schedule(&offers, &mut held, true, active, |_| None).is_empty());
        confirm_request(&mut held, a, f);
        assert!(matches!(held[&(a, x)], Request::Confirmed));
        assert!(schedule(&offers, &mut held, true, |_| Some((f, 2))).is_empty());
        assert_eq!(
            schedule(&offers, &mut held, true, |_| Some((f, 2))),
            vec![(x, vec![b, a])]
        );
    }

    #[test]
    fn default_pull_keeps_successor_claims_and_falls_back_when_owner_disappears() {
        let (a, b, c, x) = ([1; 32], [2; 32], [3; 32], [4; 32]);
        let mut held = BTreeMap::from([((a, x), Request::Successor(7u8))]);
        let offers = [(a, x), (b, x), (c, x)];
        assert_eq!(
            schedule(&offers, &mut held, false, |_| unreachable!()),
            vec![(x, vec![b, c])]
        );
        held.insert((b, x), Request::Ordinary(None));
        assert!(schedule(&offers, &mut held, false, |_| unreachable!()).is_empty());
        assert_eq!(
            schedule(&[(a, x), (c, x)], &mut held, false, |_| unreachable!()),
            vec![(x, vec![c])]
        );
        assert_eq!(held[&(a, x)].claim(), Some(7));
    }

    #[test]
    fn one_owner_per_body_and_repair_rotation() {
        let schedule = |offers: &[(Id, Id)], requests: &BTreeMap<(Id, Id), Option<u8>>, due| {
            let mut held = requests
                .iter()
                .map(|(k, v)| (*k, v.map_or(Request::Ordinary(None), Request::Successor)))
                .collect();
            super::schedule(offers, &mut held, due, |_, _| false, |_| None)
        };
        let (a, b, c, x, y) = ([1; 32], [2; 32], [3; 32], [4; 32], [5; 32]);
        let offers = [(a, x), (b, x), (c, x), (b, y)];
        let mut requests = BTreeMap::<_, Option<u8>>::new();
        assert_eq!(
            schedule(&offers, &requests, false),
            vec![(x, vec![a, b, c]), (y, vec![b])]
        );

        requests.insert((a, x), None);
        assert_eq!(schedule(&offers, &requests, false), vec![(y, vec![b])]);
        assert_eq!(schedule(&offers, &requests, true)[0], (x, vec![b, c, a]));
        assert_eq!(schedule(&offers[..1], &requests, true), vec![(x, vec![a])]);
        requests.insert((b, y), Some(1));
        assert_eq!(schedule(&offers, &requests, true).len(), 1);

        assert_eq!(
            schedule(&offers[1..], &requests, false),
            vec![(x, vec![b, c])]
        );
    }

    #[test]
    fn exact_request_ack_counts_once_and_never_blocks_fallback() {
        let (a, b, x, f) = ([1; 32], [2; 32], [3; 32], [4; 32]);
        let offers = [(a, x), (b, x)];
        let mut held = BTreeMap::from([((a, x), Request::<u8>::Awaiting(f))]);
        confirm_request(&mut held, b, f);
        confirm_request(&mut held, a, x);
        assert!(matches!(held[&(a, x)], Request::Awaiting(_)));
        confirm_request(&mut held, a, f);
        assert!(schedule(&offers, &mut held, true, |_| None).is_empty());
        confirm_request(&mut held, a, f);
        assert_eq!(
            schedule(&offers, &mut held, true, |_| None),
            vec![(x, vec![b, a])]
        );
    }

    #[test]
    fn live_repair_can_bridge_a_gap_but_only_new_work_rearms_it() {
        let (a, b, x, f) = ([1; 32], [2; 32], [3; 32], [4; 32]);
        let offers = [(a, x), (b, x)];
        let mut held = BTreeMap::from([((a, x), Request::<u8>::Ordinary(None))]);
        // H437 peer 0: first accepts sampled at the decision cadence.
        for n in [6282, 6312, 6333, 6333, 6356, 6367, 6426, 6426, 6479] {
            assert!(schedule(&offers, &mut held, true, |_| Some((f, n))).is_empty());
        }
        for sample in [None, Some((b, 6480)), Some((f, 6478))] {
            let mut live = BTreeMap::from([((a, x), Request::<u8>::Advancing(f, 6479))]);
            assert_eq!(
                schedule(&offers, &mut live, true, |_| sample),
                vec![(x, vec![b, a])]
            );
        }
        assert!(schedule(&offers, &mut held, true, |_| Some((f, 6479))).is_empty());
        assert_eq!(
            schedule(&offers, &mut held, true, |_| Some((f, 6479))),
            vec![(x, vec![b, a])]
        );
        assert!(held.is_empty());
    }

    #[test]
    fn advancing_repair_keeps_one_source_but_duplicates_do_not() {
        let (a, b, x, y, f) = ([1; 32], [2; 32], [3; 32], [4; 32], [5; 32]);
        let offers = [(a, x), (b, x)];
        let mut held = BTreeMap::from([((a, x), Request::<u8>::Ordinary(None))]);
        for n in [12, 18] {
            assert!(schedule(&offers, &mut held, true, |p| {
                assert_eq!(p, a);
                Some((f, n))
            })
            .is_empty());
        }
        assert!(schedule(&offers, &mut held, false, |_| unreachable!()).is_empty());
        for sample in [None, Some((f, 18)), Some((f, 15)), Some((y, 20))] {
            held.insert((a, x), Request::Ordinary(Some((f, 18))));
            assert_eq!(
                schedule(&offers, &mut held, true, |_| sample),
                vec![(x, vec![b, a])]
            );
            assert!(held.is_empty());
        }
        held.insert((a, x), Request::Ordinary(None));
        held.insert((a, y), Request::Successor(3));
        assert_eq!(
            schedule(
                &[(a, x), (b, x), (a, y)],
                &mut held,
                true,
                |_| unreachable!()
            ),
            vec![(x, vec![b, a])]
        );
        assert_eq!(held[&(a, y)].claim(), Some(3));
    }
}
