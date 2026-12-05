use std::{fs, path::Path};
use syn::{ItemUse, Path as RustPath, UseTree, visit::Visit};

#[test]
fn generator_dependencies_point_toward_shared_contracts() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for layer in ["shared", "features"] {
        walk(&root.join(layer), layer, &mut |source, layer| {
            let code = fs::read_to_string(source).unwrap();
            let ast = syn::parse_file(&code).unwrap();
            let depth = source.strip_prefix(&root).unwrap().components().count() - 1;
            let feature_depth = if source.ends_with("mod.rs") {
                depth
            } else {
                depth + 1
            };
            let mut imports = Imports {
                layer,
                feature_depth,
                violations: Vec::new(),
            };
            imports.visit_file(&ast);
            assert!(
                imports.violations.is_empty(),
                "{} uses prohibited dependencies {:?}",
                source.display(),
                imports.violations
            );
        });
    }
}

fn walk(path: &Path, layer: &str, run: &mut impl FnMut(&Path, &str)) {
    for entry in fs::read_dir(path).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            walk(&entry.path(), layer, run);
        } else if entry
            .path()
            .extension()
            .is_some_and(|extension| extension == "rs")
        {
            run(&entry.path(), layer);
        }
    }
}

struct Imports<'a> {
    layer: &'a str,
    feature_depth: usize,
    violations: Vec<String>,
}

impl Imports<'_> {
    fn check(&mut self, parts: &[String]) {
        let first = parts.first().map(String::as_str);
        let layer = parts.get(1).map(String::as_str);
        let parent = parts
            .iter()
            .take_while(|part| part.as_str() == "super")
            .count();
        let absolute = matches!(first, Some("crate" | "saltation_gen"));
        let cross_layer = absolute
            && (layer == Some("app") || (layer == Some("features") && self.layer == "shared"));
        let sibling_feature = self.layer == "features"
            && ((absolute && layer == Some("features"))
                || (parent > 0
                    && parent >= self.feature_depth.saturating_sub(1)
                    && parts.get(parent).is_some_and(|part| part != "shared")));
        let prohibited_store = matches!(first, Some("oracledb" | "oracle"));
        if cross_layer || sibling_feature || prohibited_store {
            self.violations.push(parts.join("::"));
        }
    }

    fn use_tree(&mut self, prefix: &mut Vec<String>, tree: &UseTree) {
        match tree {
            UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                self.use_tree(prefix, &path.tree);
                prefix.pop();
            }
            UseTree::Group(group) => {
                for item in &group.items {
                    self.use_tree(prefix, item);
                }
            }
            UseTree::Name(name) => {
                prefix.push(name.ident.to_string());
                self.check(prefix);
                prefix.pop();
            }
            UseTree::Rename(rename) => {
                prefix.push(rename.ident.to_string());
                self.check(prefix);
                prefix.pop();
            }
            UseTree::Glob(_) => self.check(prefix),
        }
    }
}

impl<'ast> Visit<'ast> for Imports<'_> {
    fn visit_item_use(&mut self, node: &'ast ItemUse) {
        self.use_tree(&mut Vec::new(), &node.tree);
    }

    fn visit_path(&mut self, node: &'ast RustPath) {
        let parts = node
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect::<Vec<_>>();
        self.check(&parts);
        syn::visit::visit_path(self, node);
    }
}

#[test]
fn shared_journals_cannot_import_feature_secret_validation() {
    for source in [
        "use crate::features::stage6::check_safe;",
        "use saltation_gen::features::{stage6::check_safe as validate};",
        "fn validate() { crate::features::stage6::check_safe(); }",
    ] {
        let mut imports = Imports {
            layer: "shared",
            feature_depth: 3,
            violations: Vec::new(),
        };
        imports.visit_file(&syn::parse_file(source).unwrap());
        assert!(!imports.violations.is_empty(), "accepted {source}");
    }
}

#[test]
fn features_share_validation_through_shared_contracts() {
    for source in [
        "use crate::shared::truth::check_safe;",
        "use crate::shared::truth::{MyDataJournal, check_safe as validate};",
        "fn validate() { crate::shared::truth::check_safe(); }",
    ] {
        let mut imports = Imports {
            layer: "features",
            feature_depth: 3,
            violations: Vec::new(),
        };
        imports.visit_file(&syn::parse_file(source).unwrap());
        assert!(imports.violations.is_empty(), "rejected {source}");
    }
}
