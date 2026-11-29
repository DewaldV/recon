use std::{
    fs,
    net::TcpListener,
    path::Path,
    process::{Command, Output},
};

use recon::storage::Store;

fn run(home: &Path, data: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recon"))
        .env("HOME", home)
        .arg("--data-dir")
        .arg(data)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn invalid_service_configuration_leaves_existing_and_new_data_untouched() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let data = directory.path().join("ledger");
    drop(Store::open(&data).unwrap());
    let database = data.join("recon.sqlite3");
    // Model the pre-budget schema so an accidental Store::open
    // would run migration 0011 and create a pre-migration backup.
    rusqlite::Connection::open(&database)
        .unwrap()
        .execute_batch(
            "DROP TABLE budget_limits; DROP TABLE budget_versions; PRAGMA user_version=10;",
        )
        .unwrap();
    let before = fs::read(&database).unwrap();
    let bad_hash = directory.path().join("bad-hash");
    fs::write(&bad_hash, "invalid-synthetic-hash\n").unwrap();
    let missing_hash = directory.path().join("missing-hash");
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    let occupied_address = occupied.local_addr().unwrap().to_string();
    let cases: &[(&[&str], &str)] = &[
        (
            &["--listen", "0.0.0.0:7310"],
            "Listen on a loopback address",
        ),
        (&["--listen", "127.0.0.1:0"], "nonzero port"),
        (
            &["--external-url", "http://recon.example.org"],
            "require HTTPS",
        ),
        (
            &["--external-url", "https://recon.example.org/path"],
            "must contain only",
        ),
        (
            &["--external-url", "https://recon.example.org"],
            "requires --password-hash-file",
        ),
        (
            &["--password-hash-file", bad_hash.to_str().unwrap()],
            "Invalid Argon2 password hash",
        ),
        (
            &["--password-hash-file", missing_hash.to_str().unwrap()],
            "Local storage unavailable",
        ),
        (&["--listen", &occupied_address], "Cannot bind"),
    ];
    for (args, error) in cases {
        for target in [&data, &directory.path().join("new-ledger")] {
            let output = run(&home, target, args);
            assert!(!output.status.success(), "{args:?}");
            assert!(
                String::from_utf8_lossy(&output.stderr).contains(error),
                "{args:?}: {output:?}"
            );
        }
        assert_eq!(fs::read(&database).unwrap(), before, "{args:?}");
        assert!(!data.join("backups").exists(), "{args:?}");
        assert!(!directory.path().join("new-ledger").exists(), "{args:?}");
    }
}

#[test]
fn offline_backup_does_not_require_service_configuration() {
    let directory = tempfile::tempdir().unwrap();
    let data = directory.path().join("ledger");
    drop(Store::open(&data).unwrap());
    let missing_hash = directory.path().join("missing-hash");
    let output = run(
        &directory.path().join("home"),
        &data,
        &[
            "--backup",
            "--listen",
            "0.0.0.0:0",
            "--external-url",
            "invalid",
            "--password-hash-file",
            missing_hash.to_str().unwrap(),
        ],
    );
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("Verified backup:"));
    assert!(fs::read_dir(data.join("backups")).unwrap().next().is_some());
}
