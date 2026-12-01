use recon::{Error, settings::Settings, storage::Store};

fn settings(version: i64) -> Settings {
    Settings {
        version,
        personal_account: "acc_personal".into(),
        personal_pot: "pot_personal".into(),
        joint_account: "acc_joint".into(),
        joint_pot: "pot_joint".into(),
    }
}

#[test]
fn destinations_are_validated_versioned_and_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    store.save_settings(settings(0)).unwrap();
    assert!(matches!(
        store.save_settings(settings(0)),
        Err(Error::Stale)
    ));
    for invalid in [
        Settings {
            personal_pot: String::new(),
            ..settings(1)
        },
        Settings {
            joint_account: "acc_personal".into(),
            ..settings(1)
        },
        Settings {
            personal_account: "account".into(),
            ..settings(1)
        },
    ] {
        assert!(store.save_settings(invalid).is_err());
    }
    drop(store);
    let store = Store::open(dir.path()).unwrap();
    let saved = store.settings().unwrap();
    assert_eq!(saved, settings(1));
    assert_eq!(saved.destination("joint").unwrap().pot_id, "pot_joint");
    assert!(Settings::default().destination("personal").is_none());
}
