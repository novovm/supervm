//! A body hash binds the complete canonical input. Only group ordinary
//! qualification pulls. A typed successor claim has its own recovery owner.
use std::collections::BTreeMap;

type Id = [u8; 32];

pub(super) fn schedule<T>(
    missing: &[(Id, Id)],
    requested: &BTreeMap<(Id, Id), Option<T>>,
    shared: bool,
    repair_due: bool,
) -> Vec<(Id, Vec<Id>)> {
    let mut groups = Vec::<(Id, Vec<Id>)>::new();
    for &(source, id) in missing {
        if requested.get(&(source, id)).is_some_and(Option::is_some) {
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
}
