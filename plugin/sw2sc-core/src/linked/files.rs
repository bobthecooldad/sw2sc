use super::*;

/// The files below a folder, by their lower-case names.
pub struct Files {
    pub(super) root: PathBuf,
    pub(super) by_name: HashMap<String, PathBuf>,
}

impl Files {
    pub fn below(root: &Path) -> Self {
        fn index(dir: &Path, out: &mut HashMap<String, PathBuf>) {
            let mut found: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
            // files before folders: of two files of one name, the one nearer the top
            found.sort_by_key(|p| (p.is_dir(), p.clone()));
            for p in found {
                if p.is_dir() {
                    index(&p, out);
                } else if let Some(n) = p.file_name() {
                    out.entry(n.to_string_lossy().to_lowercase()).or_insert(p);
                }
            }
        }
        let mut by_name = HashMap::new();
        index(root, &mut by_name);
        Files { root: root.into(), by_name }
    }

    /// The file SolidWorks saved as `saved`: at its saved path below the folder, at that path's
    /// ends, else by its name anywhere below. `root_file` is the assembly's own saved path.
    pub fn find(&self, root_file: &str, saved: &str) -> Option<PathBuf> {
        let ways = lookup_paths(root_file, saved);
        let at_path = ways[..ways.len() - 1].iter().map(|r| self.root.join(r)).find(|f| f.is_file());
        at_path.or_else(|| self.by_name.get(&basename(saved).to_lowercase()).cloned())
    }
}
