pub(crate) const MAX_PATH: usize = 4096;

/// Canonical path in a single delegated root. Parent traversal is rejected even
/// if normalizing it could remain inside the root, matching the service contract.
pub(crate) fn canonical(path: &str, cwd: &str) -> Option<String> {
    if path.is_empty() || path.as_bytes().contains(&0) || !cwd.starts_with('/') {
        return None;
    }
    let mut result = if path.starts_with('/') {
        String::new()
    } else {
        cwd.trim_end_matches('/').to_owned()
    };
    for component in path.split('/') {
        match component {
            "" | "." => {}
            ".." => return None,
            value => {
                result.push('/');
                result.push_str(value);
            }
        }
    }
    if result.is_empty() {
        result.push('/');
    }
    (result.len() <= MAX_PATH).then_some(result)
}

pub(crate) fn relative(path: &str) -> &str {
    path.trim_start_matches('/')
}
