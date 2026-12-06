use super::{Attributes, Result};

#[derive(Debug)]
pub(super) enum Node {
    Leaf(f32),
    Branch {
        feature: usize,
        threshold: f32,
        yes: usize,
        no: usize,
    },
}

pub(super) fn decode(a: &mut Attributes, columns: &[usize]) -> Result<Vec<Node>> {
    if a.integer("n_targets")? != 1 || a.take("post_transform", 3, 4)?.one(4)? != b"NONE" {
        return Err("unsupported tree output".into());
    }
    let ids = a.ints("nodes_nodeids")?;
    let n = ids.len();
    let trees = a.ints("nodes_treeids")?;
    let features = a.ints("nodes_featureids")?;
    let yes = a.ints("nodes_truenodeids")?;
    let no = a.ints("nodes_falsenodeids")?;
    let missing = a.ints("nodes_missing_value_tracks_true")?;
    let hits = a.floats("nodes_hitrates")?;
    let thresholds = a.floats("nodes_values")?;
    let modes = a.take("nodes_modes", 8, 9)?.bytes(9)?;
    if n == 0
        || [
            trees.len(),
            features.len(),
            yes.len(),
            no.len(),
            missing.len(),
            hits.len(),
            thresholds.len(),
            modes.len(),
        ]
        .iter()
        .any(|&s| s != n)
        || trees.iter().chain(&missing).any(|&v| v != 0)
        || ids.iter().enumerate().any(|(i, &id)| id != i as i64)
    {
        return Err("invalid tree node arrays".into());
    }
    let targets = a.ints("target_nodeids")?;
    let target_ids = a.ints("target_ids")?;
    let target_trees = a.ints("target_treeids")?;
    let weights = a.floats("target_weights")?;
    if [target_ids.len(), target_trees.len(), weights.len()]
        .iter()
        .any(|&s| s != targets.len())
        || target_ids.iter().chain(&target_trees).any(|&v| v != 0)
    {
        return Err("invalid tree targets".into());
    }
    let mut leaves = vec![None; n];
    for (id, weight) in targets.into_iter().zip(weights) {
        if leaves
            .get_mut(id as usize)
            .ok_or("invalid target node")?
            .replace(weight)
            .is_some()
        {
            return Err("duplicate leaf weight".into());
        }
    }
    let mut parent = vec![false; n];
    let mut nodes = Vec::with_capacity(n);
    for i in 0..n {
        nodes.push(match (modes[i], leaves[i]) {
            (b"LEAF", Some(w)) if yes[i] == 0 && no[i] == 0 => Node::Leaf(w),
            (b"BRANCH_LEQ", None) => {
                for child in [yes[i], no[i]] {
                    if child <= i as i64
                        || std::mem::replace(
                            parent
                                .get_mut(child as usize)
                                .ok_or("invalid branch target")?,
                            true,
                        )
                    {
                        return Err("invalid tree topology".into());
                    }
                }
                Node::Branch {
                    feature: *columns
                        .get(features[i] as usize)
                        .ok_or("invalid tree feature")?,
                    threshold: thresholds[i],
                    yes: yes[i] as usize,
                    no: no[i] as usize,
                }
            }
            _ => return Err("invalid tree mode or leaf target".into()),
        })
    }
    if parent[1..].contains(&false) {
        return Err("unreachable tree node".into());
    }
    Ok(nodes)
}

pub(super) fn evaluate(nodes: &[Node], features: &[f32; 12]) -> f32 {
    let mut index = 0;
    loop {
        match nodes[index] {
            Node::Leaf(w) => return w,
            Node::Branch {
                feature,
                threshold,
                yes,
                no,
            } => {
                index = if features[feature] <= threshold {
                    yes
                } else {
                    no
                }
            }
        }
    }
}
