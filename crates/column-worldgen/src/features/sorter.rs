//! Порядок фич по шагам (`FeatureSorter`): топологическая сортировка списков фич биомов.
//!
//! Номер фичи внутри шага попадает в зерно (`setFeatureSeed`), поэтому порядок обязан
//! совпадать с ванильным, включая разбор ничьих через номера по первому появлению.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::data::Result;

type Key = (usize, usize);

/// `sources[биом][шаг]` это списки идентификаторов размещенных фич. Результат: фичи по шагам.
pub fn build_features_per_step(sources: &[Vec<Vec<String>>]) -> Result<Vec<Vec<String>>> {
    let mut index_of: HashMap<&str, usize> = HashMap::new();
    let mut names: Vec<&str> = Vec::new();
    let mut edges: BTreeMap<Key, BTreeSet<Key>> = BTreeMap::new();
    let mut max_step = 0;
    for source in sources {
        max_step = max_step.max(source.len());
        let mut list: Vec<Key> = Vec::new();
        for (step, features) in source.iter().enumerate() {
            for f in features {
                let next = names.len();
                let idx = *index_of.entry(f.as_str()).or_insert_with(|| {
                    names.push(f.as_str());
                    next
                });
                list.push((step, idx));
            }
        }
        for i in 0..list.len() {
            let data = edges.entry(list[i]).or_default();
            if i + 1 < list.len() {
                data.insert(list[i + 1]);
            }
        }
    }
    let mut discovered = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    let mut sorted: Vec<Key> = Vec::new();
    let keys: Vec<Key> = edges.keys().copied().collect();
    for key in keys {
        if !discovered.contains(&key)
            && dfs(&edges, &mut discovered, &mut visiting, &mut sorted, key)
        {
            return Err("цикл в порядке фич".into());
        }
    }
    sorted.reverse();
    let mut out = Vec::new();
    for step in 0..max_step {
        out.push(
            sorted
                .iter()
                .filter(|k| k.0 == step)
                .map(|k| names[k.1].to_string())
                .collect(),
        );
    }
    Ok(out)
}

fn dfs(
    edges: &BTreeMap<Key, BTreeSet<Key>>,
    discovered: &mut BTreeSet<Key>,
    visiting: &mut BTreeSet<Key>,
    sorted: &mut Vec<Key>,
    current: Key,
) -> bool {
    if discovered.contains(&current) {
        return false;
    }
    if visiting.contains(&current) {
        return true;
    }
    visiting.insert(current);
    if let Some(next) = edges.get(&current) {
        for &n in next {
            if dfs(edges, discovered, visiting, sorted, n) {
                return true;
            }
        }
    }
    visiting.remove(&current);
    discovered.insert(current);
    sorted.push(current);
    false
}
