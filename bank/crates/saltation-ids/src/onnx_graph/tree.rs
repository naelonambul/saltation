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

pub(super) fn decode(a: &mut Attributes) -> Result<Vec<Vec<Node>>> {
    if a.ints("classlabels_int64s")? != [0, 1] || a.take("post_transform", 3, 4)?.one(4)? != b"NONE"
    {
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
        || missing.iter().any(|&v| v != 0)
    {
        return Err("invalid tree node arrays".into());
    }
    let targets = a.ints("class_nodeids")?;
    let target_ids = a.ints("class_ids")?;
    let target_trees = a.ints("class_treeids")?;
    let weights = a.floats("class_weights")?;
    if [target_ids.len(), target_trees.len(), weights.len()]
        .iter()
        .any(|&s| s != targets.len())
        || target_ids.iter().any(|&v| v != 0)
    {
        return Err("invalid tree targets".into());
    }
    let mut starts = Vec::new();
    for i in 0..n {
        if ids[i] == 0 {
            starts.push(i);
        }
        let start = *starts.last().ok_or("missing tree root")?;
        if trees[i] != starts.len() as i64 - 1 || ids[i] != (i - start) as i64 {
            return Err("invalid tree node index".into());
        }
    }
    if starts.len() != 100 {
        return Err("expected 100 trees".into());
    }
    starts.push(n);
    let mut leaves = vec![None; n];
    for ((tree, id), weight) in target_trees.into_iter().zip(targets).zip(weights) {
        if !(0..100).contains(&tree) || !(0.0..=0.01).contains(&weight) {
            return Err("invalid class weight or tree".into());
        }
        let t = tree as usize;
        if !(0..(starts[t + 1] - starts[t]) as i64).contains(&id)
            || leaves[starts[t] + id as usize].replace(weight).is_some()
        {
            return Err("invalid class node".into());
        }
    }
    let mut forest = Vec::new();
    for bounds in starts.windows(2) {
        let start = bounds[0];
        let end = bounds[1];
        let mut parent = vec![false; end - start];
        let mut nodes = Vec::with_capacity(end - start);
        for i in start..end {
            nodes.push(match (modes[i], leaves[i]) {
                (b"LEAF", Some(w)) if yes[i] == 0 && no[i] == 0 => Node::Leaf(w),
                (b"BRANCH_LEQ", None) => {
                    for child in [yes[i], no[i]] {
                        if child <= ids[i]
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
                        feature: usize::try_from(features[i])
                            .ok()
                            .filter(|&f| f < 12)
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
        forest.push(nodes);
    }
    Ok(forest)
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
