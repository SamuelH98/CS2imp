//! Helpers shared by the unit tests.

/// Run `tests/make_test_vmf.py` and return the VMF it prints. The only process the tests start.
pub fn make_test_vmf(args: &str) -> String {
    let out = std::process::Command::new("python3")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/make_test_vmf.py"))
        .args(args.split_whitespace())
        .output()
        .expect("python3 needed for this test");
    assert!(out.status.success(), "make_test_vmf.py failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).expect("make_test_vmf.py printed invalid UTF-8")
}
