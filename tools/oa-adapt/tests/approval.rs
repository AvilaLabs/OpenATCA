//! `oa-adapt approve` and what a start reads of it (OA-AUDIT-025).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_adapt::approval::{chain_of, find};
use oa_adapt::cli::run;
use oa_adapt::manifest::{
    issue_new_package, write_new_package, ChangeClass, IssueComponents, IssueRequest,
};
use oa_airspace::model::{empty_model, Meta};
use oa_airspace::snapshot::encode;
use oa_sha256::{sha256, to_hex, Digest};
use std::fs;
use std::path::{Path, PathBuf};

fn fresh(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-approval-{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    dir
}

/// Issues a package at `dir/package`, in place of the one there, whose map has the buffer `buffer_m`.
fn issue(dir: &Path, buffer_m: u32) -> Digest {
    let snapshot = encode(&empty_model(Meta {
        nasr_effective: 20_261_029,
        cifp_cycle: 2611,
        artcc: "ZAU".to_owned(),
        buffer_m,
        nasr_sha256: [0x11; 32],
        cifp_sha256: [0x22; 32],
    }))
    .unwrap();
    let (before, root) = (dir.join("before"), dir.join("package"));
    let _ = fs::remove_dir_all(&before);
    let _ = fs::remove_dir_all(&root);
    let previous = write_new_package(&before, &snapshot, "before", "ZAU", "BASE-1").unwrap();
    let request = IssueRequest {
        release: "adapt-1",
        facility: "ZAU",
        change_ref: "CHG-1",
        previous_root: &before,
        previous_manifest_sha256: previous,
        change_class: ChangeClass::Initial,
        issuer_principal_id: "issuer-1",
        approver_principal_id: "approver-2",
        reason: "initial issue",
    };
    let components = IssueComponents {
        snapshot: &snapshot,
        ..IssueComponents::default()
    };
    issue_new_package(&root, &components, &request).unwrap().1
}

/// Runs the command for `person` of a registry in which 103 may configure and 105 may only operate.
fn approve(dir: &Path, manifest: Digest, person: &str) -> Result<String, String> {
    let registry = dir.join("principals.tsv");
    let people = b"OACERT-LOCAL-PRINCIPALS-V1\n103\tconfigure\n105\toperate\n";
    fs::write(&registry, people).unwrap();
    let args = [
        "approve",
        "--package-root",
        dir.join("package").to_str().unwrap(),
        "--expected-manifest-sha256",
        &to_hex(&manifest),
        "--audit-registry",
        registry.to_str().unwrap(),
        "--audit-registry-sha256",
        &to_hex(&sha256(people)),
        "--audit-principal",
        person,
    ]
    .map(str::to_owned);
    let mut out = Vec::new();
    run(&args, &mut out).map_err(|e| e.to_string())?;
    Ok(String::from_utf8(out).unwrap())
}

// Derivation: 105 may operate and 999 is nobody, so neither approves and the chain has who asked and
// why not. 103 may configure: the approval is the third record. Asked again it is the same one and
// nothing is written. A start finds it through a link to the package as well.
// REQ: OA-AUDIT-025
#[test]
fn a_person_with_the_role_approves_once_and_another_is_refused_and_recorded() {
    let dir = fresh("role");
    let manifest = issue(&dir, 92_600);
    let root = dir.join("package");
    assert_eq!(find(&root, manifest), Ok(None), "no chain yet");
    for person in ["105", "999"] {
        let refused = approve(&dir, manifest, person).unwrap_err();
        assert!(refused.contains("may not approve"), "{refused}");
        assert_eq!(find(&root, manifest), Ok(None), "{person}");
        let chain = fs::read(chain_of(&root).unwrap()).unwrap();
        let chain = String::from_utf8_lossy(&chain).into_owned();
        assert!(chain.contains("PACKAGE NOT APPROVED"));
        assert!(chain.contains(&format!("asked_by\t{person}\nreason\t")));
    }
    let said = approve(&dir, manifest, "103").unwrap();
    assert!(said.contains("\nrecord\t3\n"), "{said}");
    let approval = find(&root, manifest).unwrap().unwrap();
    assert_eq!((approval.principal, approval.record), (103, 3));
    assert_eq!(approval.manifest_sha256, manifest);

    let chain = fs::read(chain_of(&root).unwrap()).unwrap();
    assert_eq!(approve(&dir, manifest, "103").unwrap(), said);
    assert_eq!(fs::read(chain_of(&root).unwrap()).unwrap(), chain);
    let link = dir.join("current");
    std::os::unix::fs::symlink(&root, &link).unwrap();
    assert_eq!(find(&link, manifest), Ok(Some(approval)));
    let _ = fs::remove_dir_all(dir);
}

// Derivation: a package with one byte changed does not verify, and one issued with another map has
// another digest: the approval of the first is not one of the second, though both were at one place
// and share its chain.
// REQ: OA-AUDIT-025
#[test]
fn a_changed_package_needs_an_approval_of_its_own() {
    let dir = fresh("changed");
    let first = issue(&dir, 92_600);
    let root = dir.join("package");
    let mut files = fs::read_dir(&root).unwrap().map(|f| f.unwrap().path());
    let file = files.next().unwrap();
    let whole = fs::read(&file).unwrap();
    let mut changed = whole.clone();
    *changed.last_mut().unwrap() ^= 1;
    fs::write(&file, changed).unwrap();
    let refused = approve(&dir, first, "103").unwrap_err();
    assert!(refused.contains("does not verify"), "{refused}");
    fs::write(&file, whole).unwrap();
    approve(&dir, first, "103").unwrap();

    let second = issue(&dir, 92_601);
    assert_ne!(first, second);
    assert_eq!(find(&root, second), Ok(None));
    approve(&dir, second, "103").unwrap();
    assert_eq!(find(&root, second).unwrap().unwrap().record, 2);
    assert_eq!(find(&root, first).unwrap().unwrap().record, 1);
    let _ = fs::remove_dir_all(dir);
}

// Derivation: a chain cut short in its second record still has its first, and the next approval cuts
// the rest off and is the second again. A chain with a byte of its first record changed gives no
// approval but an error, and is not written to.
// REQ: OA-AUDIT-025
#[test]
fn a_cut_chain_keeps_its_approvals_and_a_broken_one_gives_none() {
    let dir = fresh("cut");
    let first = issue(&dir, 92_600);
    approve(&dir, first, "103").unwrap();
    let second = issue(&dir, 92_601);
    approve(&dir, second, "103").unwrap();
    let root = dir.join("package");
    let chain = chain_of(&root).unwrap();
    let whole = fs::read(&chain).unwrap();
    fs::write(&chain, &whole[..whole.len() - 3]).unwrap();
    assert_eq!(find(&root, first).unwrap().unwrap().record, 1);
    assert_eq!(find(&root, second), Ok(None));
    approve(&dir, second, "103").unwrap();
    assert_eq!(find(&root, second).unwrap().unwrap().record, 2);

    let mut broken = fs::read(&chain).unwrap();
    broken[100] ^= 1;
    fs::write(&chain, &broken).unwrap();
    assert!(find(&root, first).is_err());
    assert!(approve(&dir, second, "103").is_err());
    assert_eq!(fs::read(&chain).unwrap(), broken);
    let _ = fs::remove_dir_all(dir);
}
