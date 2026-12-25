use std::collections::{BTreeMap, HashSet};

use tokio_postgres::{Error, Transaction};

use super::scheduled_write::Preparation;

// extract_direct_message_recipient_ids returns list(set(ids)). The first
// missing ID in that order is observable in the API error. Reproduce
// CPython's integer slots for this insert-only case.
fn insert(table: &mut [Option<i32>], id: i32, budget: &mut usize) -> Option<bool> {
    let mask = table.len() - 1;
    let mut hash = if id == -1 { -2 } else { id } as i64 as u64;
    let mut index = hash as usize & mask;
    loop {
        let probes = if index + 9 <= mask { 10 } else { 1 };
        for slot in &mut table[index..index + probes] {
            *budget = budget.checked_sub(1)?;
            match *slot {
                None => {
                    *slot = Some(id);
                    return Some(true);
                }
                Some(existing) if existing == id => return Some(false),
                _ => {}
            }
        }
        hash >>= 5;
        index = (index * 5 + 1).wrapping_add(hash as usize) & mask;
    }
}

pub(super) fn set_order(ids: &[i32]) -> impl Iterator<Item = i32> {
    ordered_ids(ids, usize::MAX).expect("trusted IDs fit the probe budget")
}

// Bound the work on crafted integer collisions. Count probes during
// growth as well as insertion.
fn requested_order(ids: &[i32]) -> Option<impl Iterator<Item = i32>> {
    ordered_ids(ids, ids.len().saturating_mul(64).max(1 << 20))
}

fn ordered_ids(ids: &[i32], budget: usize) -> Option<impl Iterator<Item = i32>> {
    Some(integer_set(ids, budget)?.into_iter().flatten())
}

fn integer_set(ids: &[i32], mut budget: usize) -> Option<Vec<Option<i32>>> {
    let mut table = vec![None; 8];
    let mut used = 0usize;
    for &id in ids {
        if insert(&mut table, id, &mut budget)? {
            used += 1;
            if used * 5 >= (table.len() - 1) * 3 {
                let growth = if used > 50_000 { 2 } else { 4 };
                let mut larger = vec![None; (used * growth + 1).next_power_of_two()];
                for entry in table.into_iter().flatten() {
                    insert(&mut larger, entry, &mut budget)?;
                }
                table = larger;
            }
        }
    }
    Some(table)
}

fn copy_capacity(len: usize) -> usize {
    if len < 5 {
        8
    } else {
        (len * 2 + 1).next_power_of_two()
    }
}

// CPython copies insert-only sets into a table sized for their current length.
pub(super) fn copied_set_order(ids: &[i32]) -> Vec<i32> {
    let source = integer_set(ids, usize::MAX).expect("trusted IDs fit the probe budget");
    let capacity = copy_capacity(source.iter().flatten().count());
    if source.len() == capacity {
        return source.into_iter().flatten().collect();
    }
    let mut table = vec![None; capacity];
    let mut budget = usize::MAX;
    for id in source.into_iter().flatten() {
        insert(&mut table, id, &mut budget).expect("trusted IDs fit the probe budget");
    }
    table.into_iter().flatten().collect()
}

// Positive IDs with separate hash slots iterate in the same order after a
// copy regardless of the order in which PostgreSQL returned the source rows.
pub(super) fn stable_copied_set_order(ids: &[i32]) -> Option<Vec<i32>> {
    let mask = copy_capacity(ids.len()) - 1;
    let slot = |id: i32| id as usize & mask;
    let mut ordered = ids.to_vec();
    ordered.sort_unstable_by_key(|id| slot(*id));
    (!ordered
        .windows(2)
        .any(|pair| slot(pair[0]) == slot(pair[1])))
    .then_some(ordered)
}

// An edit retaining the conversation uses display-recipient order
// (ascending user ID). Explicit IDs use Python's integer set order.
pub(super) fn first_inactive(
    requested: Option<&[i32]>,
    mut inactive: BTreeMap<i32, String>,
) -> Option<String> {
    match requested {
        Some(ids) if inactive.len() > 1 => {
            requested_order(ids)?.find_map(|id| inactive.remove(&id))
        }
        _ => inactive.pop_first().map(|(_, email)| email),
    }
}

// Run only on a failed lookup or invalid body. Django first looks up
// foreign IDs using the delivery address, before validating body text.
pub(super) async fn invalid_user<'a>(
    tx: &Transaction<'_>,
    realm: i32,
    ids: &[i32],
    explicit: bool,
    bots: Option<&HashSet<String>>,
) -> Result<Option<Preparation<'a>>, Error> {
    let mut missing = HashSet::new();
    for row in tx
        .query(
            "SELECT DISTINCT requested.id, u.delivery_email
         FROM unnest($1::int[]) AS requested(id)
         LEFT JOIN zulip.zerver_userprofile u ON u.id = requested.id
         WHERE u.realm_id IS DISTINCT FROM $2",
            &[&ids, &realm],
        )
        .await?
    {
        if let Some(email) = row.try_get::<_, Option<&str>>(1)? {
            let Some(bots) = bots else {
                return Ok(Some(Preparation::Delegate));
            };
            if crate::draft_recipients::is_cross_realm_bot(email, bots) {
                continue;
            }
        }
        missing.insert(row.try_get::<_, i32>(0)?);
    }
    Ok(match missing.len() {
        0 => None,
        _ if !explicit => missing.into_iter().min().map(Preparation::InvalidUser),
        1 => missing.into_iter().next().map(Preparation::InvalidUser),
        _ => match requested_order(ids) {
            Some(mut order) => order
                .find(|id| missing.contains(id))
                .map(Preparation::InvalidUser),
            None => Some(Preparation::Delegate),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_display_and_explicit_recipient_order() {
        let users = BTreeMap::from([(6, "six".to_owned()), (8, "eight".to_owned())]);
        assert_eq!(first_inactive(None, users.clone()).as_deref(), Some("six"));
        assert_eq!(
            first_inactive(Some(&[6, 8, 6]), users.clone()).as_deref(),
            Some("eight")
        );
        let mut ids = vec![6; 1025];
        ids.push(8);
        assert_eq!(first_inactive(Some(&ids), users).as_deref(), Some("eight"));
    }

    #[test]
    fn charges_probes_for_collisions_duplicates_and_table_growth() {
        assert!(ordered_ids(&[1, 9], 2).is_none());
        assert!(ordered_ids(&[1, 1], 1).is_none());
        assert!(ordered_ids(&[0, 1, 2, 3, 4], 5).is_none());
        assert_eq!(ordered_ids(&[0, 1, 2, 3, 4], 10).unwrap().count(), 5);
    }

    #[test]
    fn matches_integer_set_order_after_collisions_and_growth() {
        for (ids, expected) in [
            (
                vec![999999999, 999999998, 999999999],
                vec![999999998, 999999999],
            ),
            (vec![-1, -2, 14, 30, 6], vec![6, 14, -1, -2, 30]),
            (
                vec![i32::MIN, i32::MAX, 0, 1, -1, 42],
                vec![i32::MIN, 0, 1, 42, -1, i32::MAX],
            ),
            (
                (0..20).map(|i| i * 8 + 1).collect(),
                vec![
                    1, 129, 9, 137, 17, 145, 25, 153, 33, 41, 49, 57, 65, 73, 81, 89, 97, 105, 113,
                    121,
                ],
            ),
        ] {
            assert_eq!(set_order(&ids).collect::<Vec<_>>(), expected);
        }
    }

    #[test]
    fn matches_copied_set_order() {
        assert_eq!(copied_set_order(&[9, 17, 25, 33]), [9, 33, 17, 25]);
        assert_eq!(
            copied_set_order(&[33, 17, 5, 9, 85, 67, 32]),
            [32, 33, 17, 67, 5, 85, 9]
        );
        assert_eq!(
            stable_copied_set_order(&[8, 7, 3, 1]),
            Some(vec![8, 1, 3, 7])
        );
        assert_eq!(stable_copied_set_order(&[9, 17, 25, 33]), None);
    }
}
