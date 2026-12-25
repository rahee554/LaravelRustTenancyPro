//! One operation on the table, and the rows it may pick from.

use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::db;

use super::table::CUSTOMERS;
use super::work::{End, Work};

/// Rows whose ids are read before the work, spread over the table.
const PICKED: i64 = 20_000;

/// A number that looks random and is the same in every run, so two databases get the same work
/// (the finalizer of SplitMix64).
pub(super) fn random(at: usize, salt: u64) -> u64 {
    let mut z = (at as u64)
        .wrapping_add(salt << 40)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The rows the work may touch, read before it starts.
pub(super) struct Rows {
    /// The row everyone changes in [`Work::OneRow`]. Never deleted.
    pub first: i64,
    ids: Vec<i64>,
    /// How many of `ids` are deleted, from the front.
    deleted: AtomicUsize,
}

impl Rows {
    pub(super) async fn read(rows: i64) -> laravel::Result<Self> {
        let every = (rows / PICKED).max(1);
        let found = db::query!(
            "SELECT id FROM tenancy_pro_console_rows WHERE id % {every} = 0 ORDER BY id LIMIT 20001"
        )
        .select()
        .await?;
        let mut ids = found
            .iter()
            .map(|row| row.try_get("id"))
            .collect::<Result<Vec<i64>, _>>()?;
        if ids.len() < 2 {
            return Err(laravel::Error::msg(
                "the table has no rows to work on; fill it first",
            ));
        }
        let first = ids.remove(0);
        Ok(Self {
            first,
            ids,
            deleted: AtomicUsize::new(0),
        })
    }

    fn any(&self, at: usize) -> i64 {
        self.ids[(random(at, 1) % self.ids.len() as u64) as usize]
    }

    fn next_to_delete(&self) -> Option<i64> {
        self.ids
            .get(self.deleted.fetch_add(1, Ordering::Relaxed))
            .copied()
    }
}

const fn unchanged() -> End {
    End::Done {
        added: 0,
        raised: false,
    }
}

pub(super) async fn one(tenant: &str, work: Work, rows: &Rows, at: usize) -> laravel::Result<End> {
    let same = |found: Vec<String>| {
        if found.iter().all(|owner| owner == tenant) {
            unchanged()
        } else {
            End::Wrong
        }
    };
    Ok(match work {
        Work::Read => {
            let id = rows.any(at);
            let owner =
                db::query!("SELECT tenant_id FROM tenancy_pro_console_rows WHERE id = {id}")
                    .scalar::<String>()
                    .await?;
            same(owner.into_iter().collect())
        }
        Work::List => {
            let customer = (random(at, 2) % CUSTOMERS) as i64;
            let found = db::query!("SELECT id, tenant_id, total, note FROM tenancy_pro_console_rows WHERE customer = {customer} ORDER BY id DESC LIMIT 20")
                .select()
                .await?;
            same(
                found
                    .iter()
                    .map(|row| row.try_get("tenant_id"))
                    .collect::<Result<_, _>>()?,
            )
        }
        Work::Insert => {
            let customer = (random(at, 3) % CUSTOMERS) as i64;
            db::query!("INSERT INTO tenancy_pro_console_rows (tenant_id, customer, total, note) VALUES ({tenant}, {customer}, 1, 'added by a console test')")
                .statement()
                .await?;
            End::Done {
                added: 1,
                raised: false,
            }
        }
        Work::Update => {
            let id = rows.any(at);
            db::query!("UPDATE tenancy_pro_console_rows SET total = total + 1 WHERE id = {id}")
                .update()
                .await?;
            unchanged()
        }
        Work::OneRow => {
            let id = rows.first;
            let changed =
                db::query!("UPDATE tenancy_pro_console_rows SET total = total + 1 WHERE id = {id}")
                    .update()
                    .await?;
            End::Done {
                added: 0,
                raised: changed == 1,
            }
        }
        _ => {
            let Some(id) = rows.next_to_delete() else {
                return Ok(End::NoneLeft);
            };
            let gone = db::query!("DELETE FROM tenancy_pro_console_rows WHERE id = {id}")
                .delete()
                .await?;
            End::Done {
                added: -(gone as i64),
                raised: false,
            }
        }
    })
}

pub(super) async fn counter(first: i64) -> laravel::Result<i64> {
    let total = db::query!("SELECT total FROM tenancy_pro_console_rows WHERE id = {first}")
        .scalar::<i64>()
        .await?;
    Ok(total.unwrap_or(-1))
}
