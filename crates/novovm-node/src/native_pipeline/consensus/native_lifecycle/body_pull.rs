//! A body hash binds the complete canonical input. Only group ordinary
//! qualification pulls. A typed successor claim has its own recovery owner.
use std::collections::BTreeMap;

type Id = [u8; 32];

pub(super) enum Request<T> {
    Successor(T),
    // Only one reply object can defer rotation for this source and body.
    Ordinary(Option<(Id, usize)>),
}

impl<T: Copy> Request<T> {
    pub(super) fn claim(&self) -> Option<T> {
        match self {
            Self::Successor(context) => Some(*context),
            Self::Ordinary(_) => None,
        }
    }
}

pub(super) fn schedule<T>(
    missing: &[(Id, Id)],
    requested: &mut BTreeMap<(Id, Id), Request<T>>,
    shared: bool,
    repair_due: bool,
    progress: impl Fn(Id) -> Option<(Id, usize)>,
) -> Vec<(Id, Vec<Id>)> {
    let mut groups = Vec::<(Id, Vec<Id>)>::new();
    for &(source, id) in missing {
        if matches!(requested.get(&(source, id)), Some(Request::Successor(_))) {
            continue;
        }
        if shared {
            if let Some((_, sources)) = groups.iter_mut().find(|(key, _)| *key == id) {
                sources.push(source);
                continue;
            }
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
            // Only consider unambiguous demand. Different fragments, stale
            // progress, an expired assembly or a lost session release the
            // source on this tick. This never authorizes a body or a vote.
            if shared && missing.iter().all(|(p, b)| *p != owner || b == id) {
                if let (Some(Request::Ordinary(last)), Some((fragment, count))) =
                    (requested.get_mut(&key), progress(owner))
                {
                    if last.is_none_or(|(old, n)| old == fragment && count > n) {
                        *last = Some((fragment, count));
                        return false;
                    }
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

    #[test]
    fn one_owner_per_body_and_repair_rotation() {
        let schedule =
            |offers: &[(Id, Id)], requests: &BTreeMap<(Id, Id), Option<u8>>, shared, due| {
                let mut held = requests
                    .iter()
                    .map(|(k, v)| (*k, v.map_or(Request::Ordinary(None), Request::Successor)))
                    .collect();
                super::schedule(offers, &mut held, shared, due, |_| None)
            };
        let (a, b, c, x, y) = ([1; 32], [2; 32], [3; 32], [4; 32], [5; 32]);
        let offers = [(a, x), (b, x), (c, x), (b, y)];
        let mut requests = BTreeMap::<_, Option<u8>>::new();
        assert_eq!(
            schedule(&offers, &requests, true, false),
            vec![(x, vec![a, b, c]), (y, vec![b])]
        );
        assert_eq!(schedule(&offers, &requests, false, false).len(), 4);
        requests.insert((a, x), None);
        assert_eq!(
            schedule(&offers, &requests, true, false),
            vec![(y, vec![b])]
        );
        assert_eq!(
            schedule(&offers, &requests, true, true)[0],
            (x, vec![b, c, a])
        );
        assert_eq!(
            schedule(&offers[..1], &requests, true, true),
            vec![(x, vec![a])]
        );
        requests.insert((b, y), Some(1));
        assert_eq!(schedule(&offers, &requests, true, true).len(), 1);
        assert_eq!(schedule(&offers, &requests, false, true).len(), 3);
        assert_eq!(
            schedule(&offers[1..], &requests, true, false),
            vec![(x, vec![b, c])]
        );
    }

    #[test]
    fn advancing_repair_keeps_one_source_but_duplicates_do_not() {
        let (a, b, x, y, f) = ([1; 32], [2; 32], [3; 32], [4; 32], [5; 32]);
        let offers = [(a, x), (b, x)];
        let mut held = BTreeMap::from([((a, x), Request::<u8>::Ordinary(None))]);
        for n in [12, 18] {
            assert!(schedule(&offers, &mut held, true, true, |p| {
                assert_eq!(p, a);
                Some((f, n))
            })
            .is_empty());
        }
        assert!(schedule(&offers, &mut held, true, false, |_| unreachable!()).is_empty());
        for sample in [None, Some((f, 18)), Some((f, 15)), Some((y, 20))] {
            held.insert((a, x), Request::Ordinary(Some((f, 18))));
            assert_eq!(
                schedule(&offers, &mut held, true, true, |_| sample),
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
                true,
                |_| unreachable!()
            ),
            vec![(x, vec![b, a])]
        );
        assert_eq!(held[&(a, y)].claim(), Some(3));
    }
}
