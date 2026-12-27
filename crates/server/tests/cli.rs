use std::process::Command;

#[test]
fn help_exits_zero_and_bad_args_exit_two() {
    let bin = env!("CARGO_BIN_EXE_overgraph-server");
    let help = Command::new(bin).arg("--help").output().unwrap();
    assert!(help.status.success());
    let text = String::from_utf8_lossy(&help.stdout);
    assert!(text.contains("overgraph-server"));

    let bad = Command::new(bin).arg("--nope").output().unwrap();
    assert_eq!(bad.status.code(), Some(2));
}
