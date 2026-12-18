use super::*;
use crate::identity::fixture;
use serde_json::{Value, json};
use std::fs;

fn example(user: &str) -> Vec<u8> {
    fixture(user, "team", "first")
}
fn snapshot(auth: &[u8]) -> UsageSnapshot {
    let mut value = crate::quota::to_snapshot(
        &json!({"account":{"type":"chatgpt","email":"case@example.test","planType":"plus"}}),
        &Value::Null,
    );
    value.account_id = vault::auth_identity(auth).unwrap();
    value
}

#[test]
fn official_single_session_only_with_optional_bom() {
    let auth = example("one");
    let mut bom = vec![0xef, 0xbb, 0xbf];
    bom.extend_from_slice(&auth);
    assert_eq!(parse(&bom).unwrap().1, vault::auth_identity(&auth).unwrap());
    let mut document: Value = serde_json::from_slice(&auth).unwrap();
    document["other_sessions"] = json!([{"tokens":{}}]);
    assert!(
        parse(&serde_json::to_vec(&document).unwrap())
            .unwrap_err()
            .contains("多个")
    );
    for bad in [
        "",
        "{",
        "null",
        "[]",
        r#"{"OPENAI_API_KEY":"private"}"#,
        r#"{"email":"test@example.test"}"#,
    ] {
        assert!(parse(bad.as_bytes()).is_err());
    }
    assert_eq!(parse(&vec![0; MAX_BYTES + 1]).unwrap_err(), TOO_BIG);
}

#[test]
fn preview_is_local_masked_and_bound_to_a_specific_dialog_and_revision() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let private = json!({"email":"case@example.test","https://api.openai.com/auth":{"chatgpt_user_id":"hidden-user","chatgpt_account_id":"team"}});
    let mut doc: Value = serde_json::from_slice(&example("hidden-user")).unwrap();
    doc["tokens"]["id_token"] =
        format!("test.{}.test", URL_SAFE_NO_PAD.encode(private.to_string())).into();
    doc["tokens"]["access_token"] = "private-secret".into();
    let raw = serde_json::to_vec(&doc).unwrap();
    let (rows, sealed) = stage(
        Input::Text(raw.clone()),
        data.path(),
        home.path().to_str().unwrap(),
    )
    .unwrap();
    let text = serde_json::to_string(&rows).unwrap();
    assert!(
        text.contains("c***@example.test")
            && !text.contains("private-secret")
            && !text.contains("case@")
            && !text.contains("hidden-user")
            && !text.contains("id_token")
    );
    assert_eq!(rows[0].status, Status::Ready);
    assert_ne!(sealed[0].as_ref().unwrap(), &raw);
    let state = Imports(Mutex::new(Some(Review {
        request_id: "example".into(),
        revision: 3,
        sealed,
        ..Default::default()
    })));
    assert_eq!(state.load("example", 3, 0).unwrap(), raw);
    assert!(state.load("wrong", 3, 0).is_err());
    assert!(state.load("example", 2, 0).is_err());
    assert!(state.load("example", 3, 1).is_err());
    state
        .access("example", |r| {
            r.expires = Some(Instant::now());
            Ok(())
        })
        .unwrap();
    assert!(state.load("example", 3, 0).is_err());
    assert_eq!(fs::read_dir(data.path()).unwrap().count(), 0);
    assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
}

#[test]
fn multi_file_preview_isolates_errors_and_rejects_ambiguous_backups() {
    let data = tempfile::tempdir().unwrap();
    let main = tempfile::tempdir().unwrap();
    let home = main.path().to_str().unwrap();
    let source = tempfile::tempdir().unwrap();
    let save = |file: &str, auth: &[u8]| {
        let path = source.path().join(file);
        fs::write(&path, auth).unwrap();
        path
    };
    let active = main.path().join("auth.json");
    fs::write(&active, example("saved")).unwrap();
    vault::import_current(data.path(), home, None, None).unwrap();
    fs::write(&active, example("current")).unwrap();
    let one = save("备份A.JSON", &example("new"));
    let files = vec![
        one.clone(),
        save("bad.json", b"not JSON"),
        save("saved.json", &example("saved")),
        save("conflict.json", &fixture("saved", "team", "another")),
        save("current.json", &example("current")),
        one.clone(),
        save("other-team.json", &fixture("new", "different", "first")),
        save("A.json", &example("ambiguous")),
        save("B.json", &fixture("ambiguous", "team", "two")),
        save("bad.txt", &example("deny")),
    ];
    let (rows, sealed) = stage(Input::Files(files), data.path(), home).unwrap();
    use Status::*;
    assert_eq!(
        rows.iter().map(|r| r.status).collect::<Vec<_>>(),
        [
            Ready, Invalid, Duplicate, Conflict, Current, Duplicate, Ready, Conflict, Conflict,
            Invalid
        ]
    );
    assert_eq!(sealed.iter().flatten().count(), 2);
    assert_eq!(fs::read(&one).unwrap(), example("new"));
    assert!(
        stage(
            Input::Files(vec![one.clone(); MAX_FILES + 1]),
            data.path(),
            home
        )
        .is_err()
    );
    let other = source.path().join("linked.json");
    fs::hard_link(one, &other).unwrap();
    assert!(read_file(&other).is_err());
    assert_eq!(fs::read(active).unwrap(), example("current"));
    assert_eq!(vault::list_accounts(data.path()).unwrap().len(), 1);
}

#[test]
fn confirmation_saves_verified_rotation_and_leaves_source_and_live_login_alone() {
    tauri::async_runtime::block_on(async {
        let data = tempfile::tempdir().unwrap();
        let main = tempfile::tempdir().unwrap();
        let home = main.path().to_str().unwrap();
        let active = main.path().join("auth.json");
        fs::write(&active, example("current")).unwrap();
        let source = main.path().join("backup.json");
        let backup = example("other");
        fs::write(&source, &backup).unwrap();
        let (_, sealed) = stage(Input::Files(vec![source.clone()]), data.path(), home).unwrap();
        fs::write(&source, example("replaced")).unwrap();
        let auth = vault::unprotect(sealed[0].as_ref().unwrap()).unwrap();
        let mut doc: Value = serde_json::from_slice(&backup).unwrap();
        doc["tokens"]["access_token"] = "rotated".into();
        let rotated = serde_json::to_vec(&doc).unwrap();
        let result = install(
            data.path(),
            home,
            &auth,
            Some("  项目组  ".into()),
            |path| async {
                let dir = PathBuf::from(path);
                assert!(dir.starts_with(data.path().join("login")));
                assert_eq!(fs::read(dir.join("auth.json")).unwrap(), backup);
                fs::write(dir.join("auth.json"), &rotated).unwrap();
                Ok(snapshot(&rotated))
            },
        )
        .await;
        assert_eq!(result.status, Status::Imported);
        let id = &result.usage.unwrap().account_id;
        assert_eq!(vault::load_saved_auth(data.path(), id).unwrap(), rotated);
        assert_eq!(fs::read(&active).unwrap(), example("current"));
        assert_eq!(fs::read(&source).unwrap(), example("replaced"));
        for dir in fs::read_dir(data.path().join("login")).unwrap() {
            assert!(!dir.unwrap().path().join("auth.json").exists());
        }
        let repeated = install(data.path(), home, &auth, Some("覆盖".into()), |_| async {
            panic!("duplicate must never call the server")
        })
        .await;
        assert_eq!(repeated.status, Status::Conflict);
        assert!(
            vault::import_new_backup(
                data.path(),
                &backup,
                snapshot(&backup).account.unwrap(),
                None
            )
            .is_err()
        );
        assert_eq!(vault::load_saved_auth(data.path(), id).unwrap(), rotated);
        assert_eq!(
            vault::list_accounts(data.path()).unwrap()[0].label,
            "项目组"
        );
        assert!(vault::rename_account(data.path(), id, &"长".repeat(81)).is_err());
        assert_eq!(
            vault::rename_account(data.path(), id, "  ").unwrap().label,
            "c***@example.test"
        );
    });
}

#[test]
fn failed_validation_and_external_login_cannot_commit() {
    tauri::async_runtime::block_on(async {
        let data = tempfile::tempdir().unwrap();
        let main = tempfile::tempdir().unwrap();
        let home = main.path().to_str().unwrap();
        let incoming = example("other");
        for (message, retry) in [
            ("网络异常 private", true),
            ("授权待核验 private", true),
            ("请求过于频繁 private", true),
            ("服务暂时不可用 private", true),
            ("登录失效 private", false),
        ] {
            let result = install(data.path(), home, &incoming, None, |_| async {
                Err(message.into())
            })
            .await;
            assert_eq!(result.status, Status::Failed);
            assert_eq!(result.retryable, retry);
            assert!(!serde_json::to_string(&result).unwrap().contains("private"));
        }
        let wrong = install(data.path(), home, &incoming, None, |_| async {
            Ok(snapshot(&example("wrong")))
        })
        .await;
        assert_eq!(wrong.status, Status::Failed);
        let changed = install(data.path(), home, &incoming, None, |path| async {
            fs::write(
                PathBuf::from(path).join("auth.json"),
                fixture("other", "team", "second"),
            )
            .unwrap();
            Ok(snapshot(&incoming))
        })
        .await;
        assert_eq!(changed.status, Status::Failed);
        let external = install(data.path(), home, &incoming, None, |_| async {
            fs::write(main.path().join("auth.json"), &incoming).unwrap();
            Ok(snapshot(&incoming))
        })
        .await;
        assert_eq!(external.status, Status::Current);
        assert!(vault::list_accounts(data.path()).unwrap().is_empty());
        for dir in fs::read_dir(data.path().join("login")).unwrap() {
            assert!(!dir.unwrap().path().join("auth.json").exists());
        }
    });
}
