//! PROBE: which work runs in which level.
use std::{collections::HashMap, sync::OnceLock};

use crate::{engine::Work, node::NodeDef, store::KeyMap};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Packing {
    Early,
    Late,
    Lazy,
    Free,
}

pub fn packing() -> Packing {
    static P: OnceLock<Packing> = OnceLock::new();
    *P.get_or_init(|| match std::env::var("ONEIROI_LEVELS").as_deref() {
        Ok("late") => Packing::Late,
        Ok("lazy") => Packing::Lazy,
        Ok("free") => Packing::Free,
        _ => Packing::Early,
    })
}

/// The level of every piece of work, and how many levels there are.
pub fn levels(work: &[Work], packing: Packing) -> (Vec<u32>, usize) {
    let mut kinds: HashMap<*const NodeDef, u32> = HashMap::new();
    let mut producer: KeyMap<u32> = KeyMap::default();
    let mut early = vec![0u32; work.len()];
    let mut kind = vec![0u32; work.len()];
    // Edges, flat: `reads[starts[i]..starts[i + 1]]` is what `i` reads.
    let mut reads: Vec<u32> = Vec::new();
    let mut starts = vec![0u32];
    for (i, item) in work.iter().enumerate() {
        let next = kinds.len() as u32;
        kind[i] = *kinds.entry(item.node as *const _).or_insert(next);
        for key in &item.inputs {
            if let Some(&from) = producer.get(key) {
                reads.push(from);
                early[i] = early[i].max(early[from as usize] + 1);
            }
        }
        starts.push(reads.len() as u32);
        for key in &item.outputs {
            producer.insert(*key, i as u32);
        }
    }
    let depth = early.iter().max().map_or(0, |d| *d as usize + 1);
    if packing == Packing::Early {
        return (early, depth);
    }
    // How long the longest chain after each is: work is in the order it
    // can run, so backwards everything which reads it comes first.
    let mut tail = vec![0u32; work.len()];
    let mut degree = vec![0u32; work.len()];
    let mut out = vec![0u32; work.len() + 1];
    for i in (0..work.len()).rev() {
        let from = &reads[starts[i] as usize..starts[i + 1] as usize];
        degree[i] = from.len() as u32;
        for &f in from {
            tail[f as usize] = tail[f as usize].max(tail[i] + 1);
            out[f as usize + 1] += 1;
        }
    }
    let late: Vec<u32> = tail.iter().map(|t| depth as u32 - 1 - t).collect();
    if packing == Packing::Late {
        return (late, depth);
    }
    for i in 0..work.len() {
        out[i + 1] += out[i];
    }
    let mut readers = vec![0u32; reads.len()];
    let mut fill = out.clone();
    for i in 0..work.len() {
        for &f in &reads[starts[i] as usize..starts[i + 1] as usize] {
            readers[fill[f as usize] as usize] = i as u32;
            fill[f as usize] += 1;
        }
    }
    let count = kinds.len();
    let mut ready: Vec<Vec<u32>> = vec![Vec::new(); count];
    let mut left = vec![0u32; count];
    for i in 0..work.len() {
        left[kind[i] as usize] += 1;
        if degree[i] == 0 {
            ready[kind[i] as usize].push(i as u32);
        }
    }
    let mut at = vec![0u32; work.len()];
    let mut level = 0u32;
    let mut done = 0;
    let mut run = Vec::new();
    while done < work.len() {
        run.clear();
        for k in 0..count {
            if ready[k].is_empty() {
                continue;
            }
            // All there is of the kind is ready: waiting gains nothing.
            let all = ready[k].len() as u32 == left[k];
            let due =
                packing == Packing::Lazy && ready[k].iter().any(|i| late[*i as usize] <= level);
            if all || due {
                run.push(k);
            }
        }
        if run.is_empty() && packing == Packing::Free {
            // The kind which holds up the longest chain.
            let longest = |k: &usize| ready[*k].iter().map(|i| tail[*i as usize]).max();
            run.extend(
                (0..count)
                    .filter(|k| !ready[*k].is_empty())
                    .max_by_key(longest),
            );
        }
        let now: Vec<u32> = run
            .iter()
            .flat_map(|k| std::mem::take(&mut ready[*k]))
            .collect();
        done += now.len();
        for &i in &now {
            at[i as usize] = level;
            left[kind[i as usize] as usize] -= 1;
        }
        for &i in &now {
            for &r in &readers[out[i as usize] as usize..out[i as usize + 1] as usize] {
                degree[r as usize] -= 1;
                if degree[r as usize] == 0 {
                    ready[kind[r as usize] as usize].push(r);
                }
            }
        }
        level += 1;
    }
    (at, level as usize)
}

/// PROBE: a switch by environment, asked once.
macro_rules! switch {
    ($name:ident, $var:literal) => {
        pub fn $name() -> bool {
            static ON: OnceLock<bool> = OnceLock::new();
            *ON.get_or_init(|| std::env::var_os($var).is_some())
        }
    };
}
switch!(log, "PROBE_LOG");
switch!(merge_gathers, "ONEIROI_GATHER");
switch!(bring_together, "ONEIROI_DOWN");
