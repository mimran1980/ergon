use std::path::{Path, PathBuf};

use ergo_aeron_cluster::ClusterError;

/// Locate a fetched Aeron jar: `<name_prefix><version>.jar`, such as
/// `aeron-all-` for the release the harness was built against.
///
/// # Errors
///
/// [`ClusterError::ConnectFailed`] when that jar is not there.
pub fn try_find_jar(name_prefix: &str) -> Result<PathBuf, ClusterError> {
    let path = Path::new(env!("HARNESS_AERON_JARS_DIR")).join(format!(
        "{name_prefix}{}.jar",
        env!("HARNESS_AERON_VERSION")
    ));
    if path.is_file() {
        return Ok(path);
    }
    Err(ClusterError::connect(format!(
        "jar {} not found. Run `just fetch-aeron-jars` first.",
        path.display()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_find_aeron_all_jar() -> Result<(), Box<dyn std::error::Error>> {
        let path = try_find_jar("aeron-all-")?;
        assert!(path.exists());
        Ok(())
    }

    #[test]
    fn test_find_aeron_cluster_jar() -> Result<(), Box<dyn std::error::Error>> {
        let path = try_find_jar("aeron-cluster-")?;
        assert!(path.exists());
        Ok(())
    }

    #[test]
    fn test_find_aeron_archive_jar() -> Result<(), Box<dyn std::error::Error>> {
        let path = try_find_jar("aeron-archive-")?;
        assert!(path.exists());
        Ok(())
    }
}
