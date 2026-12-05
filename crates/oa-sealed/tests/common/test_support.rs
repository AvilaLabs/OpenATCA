use std::path::PathBuf;

pub fn scratch(name: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!("oa-sealed-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    directory
}

/// The data directory beside the repository, which a developer's own tests may use when
/// `OPENATCA_DATA` is not set. Shipped code has no such default.
#[allow(dead_code)]
pub fn default_data_root() -> PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../openatca-data")
}
