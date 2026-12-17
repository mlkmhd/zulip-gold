use std::collections::{BTreeMap, HashSet};

use tokio_postgres::{Error, Transaction};

use super::scheduled_write::Preparation;

// Bound time spent probing colliding user-supplied integers.
const MAX_SET_ORDER_IDS: usize = 1024;

// extract_direct_message_recipient_ids returns list(set(ids)). The first
// missing ID in that order is observable in the API error. Reproduce
// CPython's integer slots only for this bounded, insert-only case.
fn insert(table: &mut [Option<i32>], id: i32) -> bool {
    let mask = table.len() - 1;
    let mut hash = if id == -1 { -2 } else { id } as i64 as u64;
    let mut index = hash as usize & mask;
    loop {
        let probes = if index + 9 <= mask { 10 } else { 1 };
        for slot in &mut table[index..index + probes] {
            match *slot {
                None => {
                    *slot = Some(id);
                    return true;
                }
                Some(existing) if existing == id => return false,
                _ => {}
            }
        }
        hash >>= 5;
        index = (index * 5 + 1).wrapping_add(hash as usize) & mask;
    }
}

pub(super) fn set_order(ids: &[i32]) -> impl Iterator<Item = i32> {
    let mut table = vec![None; 8];
    let mut used = 0usize;
    for &id in ids {
        if insert(&mut table, id) {
            used += 1;
            if used * 5 >= (table.len() - 1) * 3 {
                let mut larger = vec![None; (used * 4 + 1).next_power_of_two()];
                for entry in table.into_iter().flatten() {
                    insert(&mut larger, entry);
                }
                table = larger;
            }
        }
    }
    table.into_iter().flatten()
}

// An edit retaining the conversation uses display-recipient order
// (ascending user ID). Explicit IDs use Python's integer set order.
pub(super) fn first_inactive(
    requested: Option<&[i32]>,
    mut inactive: BTreeMap<i32, String>,
) -> Option<String> {
    match requested {
        Some(ids) if inactive.len() > 1 => {
            if ids.len() > MAX_SET_ORDER_IDS {
                return None;
            }
            set_order(ids).find_map(|id| inactive.remove(&id))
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
        _ if ids.len() > MAX_SET_ORDER_IDS => Some(Preparation::Delegate),
        _ => set_order(ids)
            .find(|id| missing.contains(id))
            .map(Preparation::InvalidUser),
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
        assert_eq!(first_inactive(Some(&[6; 1025]), users), None);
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
}
