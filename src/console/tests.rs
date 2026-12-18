use super::*;
use crate::catalog::{Catalog, Connection, Profile, Source};
use serde_json::{Value, json};

const RECEIVER: &str = "1234567890abcdef1234567890abcdef";

fn fixture() -> (tempfile::TempDir, Paths, Host) {
    let work = tempfile::tempdir().unwrap();
    let home = work.path().join("home");
    fs::create_dir(&home).unwrap();
    let paths = Paths {
        root: work.path().into(),
        config: work.path().join("config"),
        home,
    };
    let host = Host {
        root: runtime_dir(&paths.home).unwrap(),
        link: paths.home.join(LINK),
        pending: None,
    };
    (work, paths, host)
}

fn unused(_: &Catalog, _: &Profile) -> Result<String, String> {
    panic!("this access must not federate");
}

const FEDERATED: &str = "https://signin.aws.amazon.com/federation?Action=login&Issuer=Grant&Destination=https%3A%2F%2Fconsole.aws.amazon.com%2F&SigninToken=fixture-token";

fn install_host(paths: &Paths, host: &mut Host) {
    let manifest = paths.home.join(MANIFEST);
    fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    fs::write(&manifest, "{}").unwrap();
    fs::create_dir_all(host.link.parent().unwrap()).unwrap();
    host.handle(Operation::Link {
        receiver: RECEIVER.into(),
    })
    .unwrap();
}

fn profile(access: Access) -> Profile {
    Profile {
        access,
        id: "fixture-access".into(),
        organization: None,
        connection: String::new(),
        alias: "IAM sintético".into(),
        cli_name: "fixture".into(),
        account_id: "012345678901".into(),
        account_name: String::new(),
        role: String::new(),
        region: String::new(),
        browser: None,
        external_session: None,
        extra: Vec::new(),
    }
}

#[test]
fn iam_uses_the_catalog_then_waits_for_a_matching_one_time_receipt() {
    let (work, paths, mut host) = fixture();
    let manifest = paths.home.join(MANIFEST);
    fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    fs::write(&manifest, "{}").unwrap();
    fs::create_dir_all(host.link.parent().unwrap()).unwrap();
    paths
        .replace(&Catalog {
            profiles: vec![profile(Access::Iam)],
            ..Catalog::default()
        })
        .unwrap();

    assert!(matches!(
        host.handle(Operation::Poll {
            receiver: RECEIVER.into()
        })
        .unwrap(),
        Reply::Error { code: "unlinked" }
    ));
    host.handle(Operation::Link {
        receiver: RECEIVER.into(),
    })
    .unwrap();
    let log = work.path().join("launch");
    let launcher = Launcher::fixture(log.clone());

    thread::scope(|scope| {
        let app = scope.spawn(|| {
            open(
                &paths,
                "fixture-access",
                &launcher,
                &Cancellation::default(),
                None,
                unused,
            )
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        let delivery = loop {
            assert!(Instant::now() < deadline);
            if let Reply::Deliver { delivery } = host
                .handle(Operation::Poll {
                    receiver: RECEIVER.into(),
                })
                .unwrap()
            {
                break delivery;
            }
            thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(fs::read_to_string(&log).unwrap(), "org.mozilla.firefox\n");
        assert_eq!(
            delivery.url,
            "https://012345678901.signin.aws.amazon.com/console/"
        );
        assert_eq!(delivery.alias, "IAM sintético");
        assert_eq!(delivery.access_id, "fixture-access");
        let receipt = |access_id: &str| Operation::Complete {
            receipt: Receipt {
                v: VERSION,
                id: delivery.id.clone(),
                access_id: access_id.into(),
                outcome: Outcome::Opened,
            },
        };
        assert!(matches!(
            host.handle(receipt("other-access")).unwrap(),
            Reply::Error {
                code: "unknown_or_expired"
            }
        ));
        assert!(matches!(
            host.handle(receipt("fixture-access")).unwrap(),
            Reply::Accepted
        ));
        assert!(matches!(
            host.handle(receipt("fixture-access")).unwrap(),
            Reply::Error {
                code: "unknown_or_expired"
            }
        ));
        assert_eq!(app.join().unwrap().unwrap(), Opened::Container);
    });
    fs::remove_dir(host.root).unwrap();
}

#[test]
fn sso_opens_firefox_without_a_host_and_preserves_the_account_and_role_in_the_shortcut() {
    let work = tempfile::tempdir().unwrap();
    let paths = Paths {
        root: work.path().into(),
        config: work.path().join("config"),
        home: work.path().into(),
    };
    let mut profile = profile(Access::Sso);
    profile.connection = "sso-fixture".into();
    profile.role = "Read+Write".into();
    let portal = "https://example.awsapps.com/start";
    paths
        .replace(&Catalog {
            profiles: vec![profile.clone()],
            connections: vec![Connection {
                id: profile.connection.clone(),
                name: "Identity Center".into(),
                start_url: portal.into(),
                region: "us-east-1".into(),
                session: "fixture".into(),
                extra: Vec::new(),
            }],
            ..Catalog::default()
        })
        .unwrap();
    let launch_log = work.path().join("launch");
    let result = open(
        &paths,
        &profile.id,
        &Launcher::fixture(launch_log.clone()),
        &Cancellation::default(),
        None,
        unused,
    )
    .unwrap();
    assert_eq!(result, Opened::Browser);
    assert_eq!(
        fs::read_to_string(launch_log).unwrap(),
        "org.mozilla.firefox\n"
    );

    let url = sso_shortcut(
        Url::parse(portal).unwrap(),
        &profile.account_id,
        &profile.role,
        None,
    )
    .unwrap();
    assert_eq!(
        url.as_str(),
        "https://example.awsapps.com/start/#/console?account_id=012345678901&role_name=Read%2BWrite"
    );
    assert!(Kind::Sso.valid_url(url.as_str()));
    for bad in [
        url.as_str().replace("awsapps.com", "awsapps.com.evil.test"),
        url.as_str().replace("https:", "http:"),
        format!("{url}&destination=https%3A%2F%2Fexample.test"),
        format!("{url}%0A"),
        format!("{url}&role_name=Other"),
    ] {
        assert!(!Kind::Sso.valid_url(&bad));
    }
    assert!(Kind::Sso.valid_url("https://ssoins-0123456789abcdef.portal.us-east-1.app.aws/#/console?account_id=012345678901&role_name=Audit"));

    // A console page travels as the shortcut's destination.
    let event =
        "https://us-east-1.console.aws.amazon.com/cloudtrailv2/home?region=us-east-1#/events/abc";
    let deep = sso_shortcut(
        Url::parse(portal).unwrap(),
        &profile.account_id,
        &profile.role,
        Some(event),
    )
    .unwrap();
    assert_eq!(
        deep.as_str(),
        format!(
            "{url}&destination=https%3A%2F%2Fus-east-1.console.aws.amazon.com%2Fcloudtrailv2%2Fhome%3Fregion%3Dus-east-1%23%2Fevents%2Fabc"
        )
    );
    assert!(Kind::Sso.valid_url(deep.as_str()));
    let opened = portal_url(
        &paths.load().unwrap(),
        &profile,
        Some(&Url::parse(event).unwrap()),
    );
    assert_eq!(opened.unwrap(), deep.as_str());
    assert!(
        sso_shortcut(
            Url::parse(portal).unwrap(),
            &profile.account_id,
            &profile.role,
            Some("https://evil.test/")
        )
        .is_none()
    );
    assert!(!Kind::Sso.valid_url(&format!("{deep}&extra=1")));
}

#[test]
fn invalid_frames_versions_and_destinations_are_rejected() {
    let (_work, _paths, host) = fixture();
    let runtime = host.root.clone();
    let mut input = Vec::new();
    for message in [
        json!({"v": 2, "id": RECEIVER, "body": {"op": "ping", "receiver": RECEIVER}}),
        json!({"v": 1, "id": RECEIVER, "body": {"op": "exec", "receiver": RECEIVER}}),
        json!({"v": 1, "id": RECEIVER, "body": {"op": "ping", "receiver": RECEIVER, "unknown": 1}}),
        json!({"v": 1, "id": RECEIVER, "body": {"op": "ping", "receiver": RECEIVER}}),
    ] {
        write_frame(&mut input, &message).unwrap();
    }
    let mut output = Vec::new();
    serve(host, &mut input.as_slice(), &mut output).unwrap();
    let mut output = output.as_slice();
    for code in ["version", "invalid_message", "invalid_message"] {
        let message: Value = decode(&mut output).unwrap();
        assert_eq!(message["body"]["code"], code);
    }
    let ready: Value = decode(&mut output).unwrap();
    assert_eq!(ready["body"], json!({"status": "ready", "linked": false}));
    assert!(output.is_empty());
    for header in [0, MAX_FRAME as u32 + 1] {
        assert_eq!(
            read_frame(&mut header.to_ne_bytes().as_slice())
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
    for url in [
        "http://012345678901.signin.aws.amazon.com/console/",
        "https://012345678901.signin.aws.amazon.com.evil.test/console/",
        "https://example.test@012345678901.signin.aws.amazon.com/console/",
        "https://012345678901.signin.aws.amazon.com:443/console/",
        "https://012345678901.signin.aws.amazon.com/console/?action=login",
        "https://signin.aws.amazon.com/federation",
    ] {
        assert!(!valid_iam(url));
    }
    fs::remove_dir(runtime).unwrap();
}

#[test]
fn expired_receipt_cannot_complete_a_claim() {
    let (_work, _paths, mut host) = fixture();
    let (stream, _peer) = UnixStream::pair().unwrap();
    host.pending = Some(Pending {
        stream,
        id: RECEIVER.into(),
        access_id: "fixture-access".into(),
        expires_at_ms: now_ms() - 1000,
    });
    let reply = host
        .handle(Operation::Complete {
            receipt: Receipt {
                v: VERSION,
                id: RECEIVER.into(),
                access_id: "fixture-access".into(),
                outcome: Outcome::Opened,
            },
        })
        .unwrap();
    assert!(matches!(
        reply,
        Reply::Error {
            code: "unknown_or_expired"
        }
    ));
    fs::remove_dir(host.root).unwrap();
}

#[test]
fn federated_unknown_and_cancelled_accesses_do_not_launch_firefox() {
    let work = tempfile::tempdir().unwrap();
    let paths = Paths {
        root: work.path().into(),
        config: work.path().join("config"),
        home: work.path().into(),
    };
    paths
        .replace(&Catalog {
            profiles: vec![profile(Access::Assume {
                source: Source::Grant {
                    id: "source".into(),
                },
                role_arn: "arn:aws:iam::012345678901:role/Audit".into(),
            })],
            ..Catalog::default()
        })
        .unwrap();
    let log = work.path().join("launch");
    let launcher = Launcher::fixture(log.clone());
    let cancel = Cancellation::default();
    assert!(
        open(&paths, "fixture-access", &launcher, &cancel, None, unused)
            .unwrap_err()
            .contains("Instala el host")
    );
    assert!(
        open(&paths, "unknown", &launcher, &cancel, None, unused)
            .unwrap_err()
            .contains("ya no existe")
    );

    let mut host = Host {
        root: runtime_dir(&paths.home).unwrap(),
        link: paths.home.join(LINK),
        pending: None,
    };
    install_host(&paths, &mut host);
    let failed = open(
        &paths,
        "fixture-access",
        &launcher,
        &cancel,
        None,
        |_, profile| {
            assert_eq!(profile.cli_name, "fixture");
            Err("Inicia sesión en Identity Center para continuar.".into())
        },
    );
    assert_eq!(
        failed.unwrap_err(),
        "Inicia sesión en Identity Center para continuar."
    );
    let forged = open(
        &paths,
        "fixture-access",
        &launcher,
        &cancel,
        None,
        |_, _| Ok("https://evil.test/federation".into()),
    );
    assert_eq!(forged.unwrap_err(), CHANNEL);

    cancel.cancel();
    assert!(
        open(&paths, "fixture-access", &launcher, &cancel, None, unused)
            .unwrap_err()
            .contains("cancelada")
    );
    assert!(!log.exists());
    fs::remove_dir_all(host.root).unwrap();
}

#[test]
fn a_linked_sso_access_opens_the_federated_console_in_its_container() {
    let (work, paths, mut host) = fixture();
    let mut sso = profile(Access::Sso);
    sso.connection = "sso-fixture".into();
    sso.role = "Audit".into();
    paths
        .replace(&Catalog {
            profiles: vec![sso],
            ..Catalog::default()
        })
        .unwrap();
    install_host(&paths, &mut host);
    let log = work.path().join("launch");
    let launcher = Launcher::fixture(log.clone());

    thread::scope(|scope| {
        let app = scope.spawn(|| {
            open(
                &paths,
                "fixture-access",
                &launcher,
                &Cancellation::default(),
                None,
                |_, profile| {
                    assert_eq!(profile.role, "Audit");
                    Ok(FEDERATED.into())
                },
            )
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        let delivery = loop {
            assert!(Instant::now() < deadline);
            if let Reply::Deliver { delivery } = host
                .handle(Operation::Poll {
                    receiver: RECEIVER.into(),
                })
                .unwrap()
            {
                break delivery;
            }
            thread::sleep(Duration::from_millis(10));
        };
        assert!(matches!(delivery.kind, Kind::Federated));
        assert_eq!(delivery.url, FEDERATED);
        assert!(matches!(
            host.handle(Operation::Complete {
                receipt: Receipt {
                    v: VERSION,
                    id: delivery.id.clone(),
                    access_id: "fixture-access".into(),
                    outcome: Outcome::Opened,
                },
            })
            .unwrap(),
            Reply::Accepted
        ));
        assert_eq!(app.join().unwrap().unwrap(), Opened::Container);
    });
    assert_eq!(fs::read_to_string(&log).unwrap(), "org.mozilla.firefox\n");
    fs::remove_dir(host.root).unwrap();
}

#[test]
fn the_first_receiver_claims_the_link_and_others_must_choose_it() {
    let (_work, _paths, mut host) = fixture();
    let other = "abcdefabcdefabcdefabcdefabcdef12";
    let claim = |host: &mut Host, receiver: &str| match host
        .handle(Operation::Claim {
            receiver: receiver.into(),
        })
        .unwrap()
    {
        Reply::Ready { linked } => linked,
        _ => panic!("claim must answer ready"),
    };
    assert!(!host.link.exists());
    assert!(claim(&mut host, RECEIVER), "the first profile links itself");
    assert!(
        !claim(&mut host, other),
        "a second profile cannot take the link"
    );
    assert!(claim(&mut host, RECEIVER));
    assert!(matches!(
        host.handle(Operation::Poll {
            receiver: other.into()
        })
        .unwrap(),
        Reply::Error { code: "unlinked" }
    ));
    host.handle(Operation::Link {
        receiver: other.into(),
    })
    .unwrap();
    assert!(!claim(&mut host, RECEIVER), "an explicit choice wins");
    assert!(matches!(
        host.handle(Operation::Claim {
            receiver: "not-an-id".into()
        })
        .unwrap(),
        Reply::Error {
            code: "invalid_message"
        }
    ));
    fs::remove_dir(host.root).unwrap();
}
