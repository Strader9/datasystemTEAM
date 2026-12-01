use crate::storage::{Row, Value};
use std::cmp::Ordering;
use std::collections::BinaryHeap;

pub struct SortKey {
    pub column: usize,
    pub ascending: bool,
    pub nulls_first: bool,
}

pub struct TopN<'a> {
    heap: BinaryHeap<Candidate<'a>>,
    keys: &'a [SortKey],
    limit: usize,
}

impl<'a> TopN<'a> {
    pub fn new(keys: &'a [SortKey], limit: usize) -> Self {
        Self {
            heap: BinaryHeap::new(),
            keys,
            limit,
        }
    }

    pub fn push(&mut self, row: Row, ordinal: usize) {
        if self.limit == 0 {
            return;
        }
        let candidate = Candidate {
            row,
            ordinal,
            keys: self.keys,
        };
        if self.heap.len() < self.limit {
            self.heap.push(candidate);
        } else if let Some(mut worst) = self.heap.peek_mut()
            && candidate < *worst
        {
            *worst = candidate;
        }
    }

    pub fn sorted(self) -> impl Iterator<Item = Row> {
        self.heap
            .into_sorted_vec()
            .into_iter()
            .map(|candidate| candidate.row)
    }
}

struct Candidate<'a> {
    row: Row,
    ordinal: usize,
    keys: &'a [SortKey],
}

impl Ord for Candidate<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        for key in self.keys {
            let a = &self.row[key.column];
            let b = &other.row[key.column];
            let order = match (a, b) {
                (Value::Null, Value::Null) => Ordering::Equal,
                (Value::Null, _) => {
                    if key.nulls_first {
                        Ordering::Less
                    } else {
                        Ordering::Greater
                    }
                }
                (_, Value::Null) => {
                    if key.nulls_first {
                        Ordering::Greater
                    } else {
                        Ordering::Less
                    }
                }
                _ if key.ascending => a.cmp(b),
                _ => b.cmp(a),
            };
            if order != Ordering::Equal {
                return order;
            }
        }
        self.ordinal.cmp(&other.ordinal)
    }
}

impl PartialOrd for Candidate<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Eq for Candidate<'_> {}

impl PartialEq for Candidate<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_best_rows_with_mixed_keys_and_null_ordering() {
        use Value::{Int, Null};
        let keys = [
            SortKey {
                column: 0,
                ascending: false,
                nulls_first: false,
            },
            SortKey {
                column: 1,
                ascending: true,
                nulls_first: true,
            },
        ];
        let mut top = TopN::new(&keys, 3);
        for (ordinal, row) in [
            vec![Null, Int(0), Int(0)],
            vec![Int(4), Int(5), Int(1)],
            vec![Int(4), Int(2), Int(2)],
            vec![Int(4), Null, Int(3)],
            vec![Int(4), Int(2), Int(4)],
            vec![Int(4), Int(2), Int(5)],
        ]
        .into_iter()
        .enumerate()
        {
            top.push(row, ordinal);
        }
        assert_eq!(
            top.sorted().collect::<Vec<_>>(),
            [
                vec![Int(4), Null, Int(3)],
                vec![Int(4), Int(2), Int(2)],
                vec![Int(4), Int(2), Int(4)],
            ]
        );
    }
}
