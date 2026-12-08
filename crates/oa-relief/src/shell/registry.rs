//! The controller registry file (OA-FLT-066): one `controller NAME` line each. Shell: it reads the bytes a
//! caller gives it.

use crate::core::signin::{ControllerName, ControllerRegistry, MAX_CONTROLLERS};
use crate::core::text::{clean, parse_name};

/// The most bytes a controller registry may hold.
pub const MAX_REGISTRY_BYTES: usize = 16 * 1024;

/// Reads a controller registry: one `controller NAME` line each, blank lines and lines starting
/// `#` skipped. Any other line, a repeated name, a name that is not one to eight capital letters
/// or digits, a registry with no controller, more than [`MAX_CONTROLLERS`] and a file over
/// [`MAX_REGISTRY_BYTES`] are refused with the line number.
pub fn parse_registry(bytes: &[u8]) -> Result<ControllerRegistry, String> {
    if bytes.len() > MAX_REGISTRY_BYTES {
        return Err(format!(
            "controller registry is {} bytes, over the {MAX_REGISTRY_BYTES} allowed; shorten the file and start again",
            bytes.len()
        ));
    }
    let text =
        core::str::from_utf8(bytes).map_err(|_| "controller registry is not text".to_owned())?;
    let mut names: Vec<ControllerName> = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let number = index.saturating_add(1);
        let fail = |reason: String| format!("controller registry line {number}: {reason}");
        let fields: Vec<&str> = line.split_ascii_whitespace().collect();
        if fields.first().is_none_or(|first| first.starts_with('#')) {
            continue;
        }
        match fields.as_slice() {
            ["controller", name] => {
                let id = parse_name(name).map_err(fail)?;
                if names.contains(&id) {
                    return Err(fail(format!(
                        "controller {} is repeated; name each controller once",
                        clean(name, 8)
                    )));
                }
                if names.len() >= MAX_CONTROLLERS {
                    return Err(fail(format!(
                        "more than {MAX_CONTROLLERS} controllers; remove controllers"
                    )));
                }
                names.push(id);
            }
            _ => {
                return Err(fail(format!(
                    "not `controller NAME`: {}",
                    clean(line.trim(), 40)
                )))
            }
        }
    }
    if names.is_empty() {
        return Err("controller registry names no controller; add one and start again".into());
    }
    names.sort_unstable();
    Ok(ControllerRegistry::new(oa_sha256::sha256(bytes), names))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn name(text: &str) -> [u8; 8] {
        parse_name(text).unwrap()
    }

    // Derivation: comments and blank lines are skipped, the names are read in order of the sort and the digest is
    // that of the bytes; every other form is refused at its own line number.
    // REQ: OA-FLT-066
    #[test]
    fn a_registry_is_strict_text_refused_by_line() {
        let ok = parse_registry(b"# who\n\ncontroller ZED\ncontroller B2\n").unwrap();
        assert_eq!(ok.names(), [name("B2"), name("ZED")]);
        assert!(ok.contains(&name("B2")));
        assert!(!ok.contains(&name("B3")));
        assert_eq!(
            ok.sha256(),
            oa_sha256::sha256(b"# who\n\ncontroller ZED\ncontroller B2\n")
        );
        let refused = |text: &str| parse_registry(text.as_bytes()).unwrap_err();
        assert_eq!(
            refused("controller ALPHA\ncontroller ALPHA\n"),
            "controller registry line 2: controller ALPHA is repeated; name each controller once"
        );
        assert!(refused("controller alpha\n").starts_with("controller registry line 1:"));
        assert!(refused("controller TOOLONGNAME\n").starts_with("controller registry line 1:"));
        assert_eq!(
            refused("\n\nuser ALPHA\n"),
            "controller registry line 3: not `controller NAME`: user ALPHA"
        );
        assert!(refused("controller\n").starts_with("controller registry line 1:"));
        assert!(refused("controller A B\n").starts_with("controller registry line 1:"));
        assert_eq!(
            refused(""),
            "controller registry names no controller; add one and start again"
        );
        assert_eq!(
            refused("# only a comment\n"),
            "controller registry names no controller; add one and start again"
        );
        assert_eq!(
            parse_registry(&[0xff, 0xfe]).unwrap_err(),
            "controller registry is not text"
        );
        assert!(parse_registry(&vec![b'#'; MAX_REGISTRY_BYTES]).is_err());
        assert_eq!(
            parse_registry(&vec![b'#'; MAX_REGISTRY_BYTES + 1]).unwrap_err(),
            format!(
                "controller registry is {} bytes, over the {MAX_REGISTRY_BYTES} allowed; shorten the file and start again",
                MAX_REGISTRY_BYTES + 1
            )
        );
        // The most is allowed and one more is refused at its line.
        let many = |count: usize| {
            (0..count)
                .map(|i| format!("controller C{i}\n"))
                .collect::<String>()
        };
        assert_eq!(
            parse_registry(many(MAX_CONTROLLERS).as_bytes())
                .unwrap()
                .names()
                .len(),
            MAX_CONTROLLERS
        );
        assert_eq!(
            parse_registry(many(MAX_CONTROLLERS + 1).as_bytes()).unwrap_err(),
            format!(
                "controller registry line {}: more than {MAX_CONTROLLERS} controllers; remove controllers",
                MAX_CONTROLLERS + 1
            )
        );
        assert!(clean("x", 1) == "x");
    }

    // Derivation: a file of exactly MAX_REGISTRY_BYTES is read, and one byte more is refused with both sizes.
    // REQ: OA-FLT-066
    #[test]
    fn a_registry_of_the_most_bytes_is_read_and_one_more_is_refused() {
        let mut exact = b"controller A1\n#".to_vec();
        exact.resize(MAX_REGISTRY_BYTES, b'x');
        assert_eq!(exact.len(), MAX_REGISTRY_BYTES);
        assert_eq!(parse_registry(&exact).unwrap().names(), [name("A1")]);
        exact.push(b'x');
        assert_eq!(
            parse_registry(&exact).unwrap_err(),
            "controller registry is 16385 bytes, over the 16384 allowed; shorten the file and start again"
        );
    }
}
