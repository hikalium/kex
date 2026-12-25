//! Turns the records of an archive into the shards of the index.

use crate::index::{DAY, Link, MAX_DIGITS, Record, Row, hash, slot, write_day, write_days};
use crate::subject::series;
use std::collections::{HashMap, HashSet};

/// Rows a hash shard should hold at most, on average.
const PER_SHARD: usize = 2048;

/// Which shard [`build`] hands out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shard {
    /// The threads that started on this day.
    Day(i64),
    /// Message-ID hashes to days.
    Ids(usize),
    /// Series numbers to days.
    Series(usize),
}

/// What [`build`] counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub messages: usize,
    pub threads: usize,
    pub id_digits: u32,
    pub series_digits: u32,
}

/// The fewest leading hex digits that keep a hash shard at `PER_SHARD` rows
/// on average.
fn digits(rows: usize) -> u32 {
    (0..MAX_DIGITS)
        .find(|&d| rows >> (4 * d) <= PER_SHARD)
        .unwrap_or(MAX_DIGITS)
}

const NONE: u32 = u32::MAX;

/// Leaves out the mails in `deleted`, and of the records that share a
/// Message-ID all but the one with the earliest time. A mail sent to two
/// lists is in the archive of each. The result is in order of time.
pub fn unique(mut records: Vec<Record>, deleted: &HashSet<String>) -> Vec<Record> {
    records.sort_by_key(|r| r.time);
    let mut seen: HashSet<&str> = HashSet::with_capacity(records.len());
    let keep: Vec<bool> = records
        .iter()
        .map(|r| !deleted.contains(&r.id) && seen.insert(&r.id))
        .collect();
    let mut keep = keep.into_iter();
    records.retain(|_| keep.next() == Some(true));
    records
}

/// For every record the record it answers, with loops cut: a mail on a loop
/// of replies starts the thread instead.
fn parents(records: &[Record]) -> Vec<u32> {
    let by_id: HashMap<&str, u32> = records
        .iter()
        .enumerate()
        .map(|(at, r)| (r.id.as_str(), at as u32))
        .collect();
    let mut parent: Vec<u32> = records
        .iter()
        .map(|r| {
            r.parent
                .as_deref()
                .and_then(|p| by_id.get(p).copied())
                .unwrap_or(NONE)
        })
        .collect();
    // 0: not visited, 1: on the path being walked, 2: known to reach a start.
    let mut state = vec![0u8; records.len()];
    let mut path = Vec::new();
    for from in 0..records.len() {
        let mut at = from;
        while state[at] == 0 {
            state[at] = 1;
            path.push(at);
            match parent[at] {
                NONE => break,
                up if state[up as usize] == 1 => {
                    parent[at] = NONE;
                    break;
                }
                up => at = up as usize,
            }
        }
        for at in path.drain(..) {
            state[at] = 2;
        }
    }
    parent
}

/// Builds every shard from `records`, which must have distinct Message-IDs
/// (see [`unique`]) and fewer than 2^32 - 1 entries. `emit` receives each
/// shard's text in the order of the pack: days ascending, ID shards, series
/// shards. An empty text stands for an empty shard.
///
/// A thread is every mail that reaches the same first mail by following
/// "answers". It is filed under the day its first mail was sent. Inside a
/// thread a mail comes after the mail it answers, and the answers to one
/// mail are in order of time.
pub fn build(records: &[Record], emit: &mut dyn FnMut(Shard, &str)) -> Counts {
    assert!(records.len() < NONE as usize, "too many mails");
    let parent = parents(records);
    let order = |&a: &u32, &b: &u32| {
        let (a, b) = (&records[a as usize], &records[b as usize]);
        (a.time, &a.id).cmp(&(b.time, &b.id))
    };

    // The answers to each mail, as one array cut by `first`.
    let mut answers: Vec<u32> = (0..records.len() as u32)
        .filter(|&at| parent[at as usize] != NONE)
        .collect();
    answers.sort_unstable_by(|a, b| {
        parent[*a as usize]
            .cmp(&parent[*b as usize])
            .then_with(|| order(a, b))
    });
    let mut first = vec![0u32; records.len() + 1];
    for &at in &answers {
        first[parent[at as usize] as usize + 1] += 1;
    }
    for at in 0..records.len() {
        first[at + 1] += first[at];
    }

    let mut starts: Vec<u32> = (0..records.len() as u32)
        .filter(|&at| parent[at as usize] == NONE)
        .collect();
    starts.sort_unstable_by(order);

    let mut ids: Vec<(u64, i64)> = Vec::with_capacity(records.len());
    let mut versions: Vec<(u64, i64)> = Vec::new();
    let mut rows: Vec<Row> = Vec::new();
    let mut row_of = vec![0u32; records.len()];
    let mut stack: Vec<u32> = Vec::new();
    let mut flush = |day: i64, rows: &mut Vec<Row>| {
        if !rows.is_empty() {
            let text = write_day(rows).expect("records hold only storable fields");
            emit(Shard::Day(day), &text);
            rows.clear();
        }
    };
    let mut current = None;
    for &start in &starts {
        let head = &records[start as usize];
        let day = head.time.div_euclid(DAY);
        if current != Some(day) {
            if let Some(day) = current {
                flush(day, &mut rows);
            }
            current = Some(day);
        }
        if let Some(key) = series(&head.from, &head.subject) {
            versions.push((key, day));
        }
        stack.push(start);
        while let Some(at) = stack.pop() {
            let record = &records[at as usize];
            row_of[at as usize] = rows.len() as u32;
            let link = match (parent[at as usize], &record.parent) {
                (NONE, None) => Link::Root,
                (NONE, Some(id)) => Link::Missing(id.clone()),
                (up, _) => Link::Up(rows.len() - row_of[up as usize] as usize),
            };
            rows.push(Row {
                time: record.time,
                link,
                id: record.id.clone(),
                from: record.from.clone(),
                subject: record.subject.clone(),
            });
            ids.push((hash(&record.id), day));
            let range = first[at as usize] as usize..first[at as usize + 1] as usize;
            stack.extend(answers[range].iter().rev());
        }
    }
    if let Some(day) = current {
        flush(day, &mut rows);
    }

    versions.sort_unstable();
    versions.dedup();
    ids.sort_unstable();
    let counts = Counts {
        messages: records.len(),
        threads: starts.len(),
        id_digits: digits(ids.len()),
        series_digits: digits(versions.len()),
    };
    let mut hashed = |pairs: &[(u64, i64)], digits: u32, shard: fn(usize) -> Shard| {
        let mut rest = pairs;
        for at in 0..1usize << (4 * digits) {
            let len = rest.partition_point(|&(h, _)| slot(h, digits) <= at);
            let (mine, later) = rest.split_at(len);
            emit(shard(at), &write_days(mine, digits));
            rest = later;
        }
    };
    hashed(&ids, counts.id_digits, Shard::Ids);
    hashed(&versions, counts.series_digits, Shard::Series);
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{find_days, parse_day, starts, thread};

    fn mail(time: i64, id: &str, parent: Option<&str>) -> Record {
        Record {
            time,
            id: id.into(),
            parent: parent.map(str::to_string),
            from: "A <a@x>".into(),
            subject: "[PATCH] thing".into(),
        }
    }

    fn run(records: &[Record]) -> (Vec<(Shard, String)>, Counts) {
        let mut out = Vec::new();
        let counts = build(records, &mut |shard, text| {
            out.push((shard, text.to_string()))
        });
        (out, counts)
    }

    fn day(out: &[(Shard, String)], day: i64) -> Vec<Row> {
        let text = out
            .iter()
            .find(|(s, _)| *s == Shard::Day(day))
            .expect("day");
        parse_day(&text.1).expect("parses")
    }

    #[test]
    fn files_a_thread_under_the_day_of_its_first_mail() {
        let records = [
            mail(2 * DAY + 5, "reply2@x", Some("reply1@x")),
            mail(DAY + 10, "root@x", None),
            mail(3 * DAY, "late@x", Some("root@x")),
            mail(DAY + 20, "reply1@x", Some("root@x")),
            mail(2 * DAY, "other@x", None),
            mail(-1, "old@x", Some("lost@x")),
        ];
        let (out, counts) = run(&records);
        assert_eq!(
            counts,
            Counts {
                messages: 6,
                threads: 3,
                id_digits: 0,
                series_digits: 0
            }
        );
        let kinds: Vec<_> = out.iter().map(|(s, _)| *s).collect();
        assert_eq!(
            kinds,
            [
                Shard::Day(-1),
                Shard::Day(1),
                Shard::Day(2),
                Shard::Ids(0),
                Shard::Series(0)
            ]
        );
        let rows = day(&out, 1);
        let shape: Vec<_> = thread(&rows, "late@x")
            .expect("found")
            .into_iter()
            .map(|m| (m.id, m.depth))
            .collect();
        assert_eq!(
            shape,
            [
                ("root@x".to_string(), 0),
                ("reply1@x".to_string(), 1),
                ("reply2@x".to_string(), 2),
                ("late@x".to_string(), 1),
            ]
        );
        assert_eq!(day(&out, -1)[0].link, Link::Missing("lost@x".into()));
        assert_eq!(day(&out, 2).len(), 1);

        let ids = &out[3].1;
        for (id, want) in [
            ("reply2@x", 1),
            ("late@x", 1),
            ("other@x", 2),
            ("old@x", -1),
        ] {
            assert_eq!(find_days(ids, hash(id), 0), Some(vec![want]), "{id}");
        }
        assert_eq!(find_days(ids, hash("lost@x"), 0), Some(vec![]));
        // Only the mails that start a thread are versions of a series.
        let key = series("A <a@x>", "[PATCH] thing").expect("a patch");
        assert_eq!(find_days(&out[4].1, key, 0), Some(vec![-1, 1, 2]));
    }

    #[test]
    fn orders_threads_and_answers_by_time_then_id() {
        let records = [
            mail(50, "b@x", None),
            mail(50, "a@x", None),
            mail(70, "z@x", Some("a@x")),
            mail(60, "y@x", Some("a@x")),
            mail(60, "x@x", Some("a@x")),
            mail(10, "early@x", Some("z@x")),
        ];
        let (out, _) = run(&records);
        let order: Vec<_> = day(&out, 0).into_iter().map(|r| r.id).collect();
        assert_eq!(order, ["a@x", "x@x", "y@x", "z@x", "early@x", "b@x"]);
    }

    #[test]
    fn cuts_loops_of_replies() {
        let records = [
            mail(1, "a@x", Some("c@x")),
            mail(2, "b@x", Some("a@x")),
            mail(3, "c@x", Some("b@x")),
            mail(4, "d@x", Some("c@x")),
            mail(5, "self@x", Some("self@x")),
        ];
        let (out, counts) = run(&records);
        assert_eq!((counts.messages, counts.threads), (5, 2));
        let rows = day(&out, 0);
        assert_eq!(rows.len(), 5);
        let all = thread(&rows, "d@x").expect("found");
        assert_eq!(all.len(), 4);
        assert_eq!(starts(&rows).count(), 2);
        // The mail where the loop was cut still names the mail it answers.
        assert!(matches!(&rows[0].link, Link::Missing(_)));
    }

    #[test]
    fn drops_deleted_and_repeated_mails() {
        let records = vec![
            mail(2, "a@x", Some("b@x")),
            mail(1, "a@x", None),
            mail(3, "b@x", None),
            mail(4, "c@x", Some("b@x")),
        ];
        let deleted = HashSet::from(["b@x".to_string()]);
        let kept = unique(records, &deleted);
        assert_eq!(kept, [mail(1, "a@x", None), mail(4, "c@x", Some("b@x"))]);
        let (out, counts) = run(&kept);
        assert_eq!((counts.messages, counts.threads), (2, 2));
        assert_eq!(day(&out, 0)[1].link, Link::Missing("b@x".into()));
    }

    #[test]
    fn splits_hash_shards_when_there_are_many_mails() {
        assert_eq!(digits(0), 0);
        assert_eq!(digits(PER_SHARD), 0);
        assert_eq!(digits(PER_SHARD + 1), 1);
        assert_eq!(digits(16 * PER_SHARD), 1);
        assert_eq!(digits(17 * PER_SHARD), 2);
        assert_eq!(digits(usize::MAX), MAX_DIGITS);

        let records: Vec<_> = (0..3000)
            .map(|n| Record {
                subject: format!("[PATCH] {n}"),
                ..mail(n, &format!("{n}@x"), None)
            })
            .collect();
        let (out, counts) = run(&records);
        assert_eq!((counts.id_digits, counts.series_digits), (1, 1));
        assert_eq!(out.len(), 1 + 16 + 16);
        let mut found = 0;
        for (shard, text) in &out {
            if let Shard::Ids(at) = shard {
                for record in &records {
                    let h = hash(&record.id);
                    if slot(h, 1) == *at {
                        assert_eq!(find_days(text, h, 1), Some(vec![0]));
                        found += 1;
                    }
                }
            }
        }
        assert_eq!(found, 3000);
        let (out, _) = run(&[]);
        assert_eq!(
            out,
            [
                (Shard::Ids(0), String::new()),
                (Shard::Series(0), String::new())
            ]
        );
    }
}
