use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, Barrier, mpsc},
    thread,
    time::{Duration, Instant},
};

use crate::{
    aws::{self, Aws, Cli, Error, Login, SessionStatus},
    browser::{Browser, Launcher},
    catalog::{self, Catalog, Connection, Organization, Paths, Profile},
    process::Cancellation,
    publication::{self, Patch, Section},
};

const EXTERNAL: &str =
    "# config preexistente\r\n[profile otro]\r\nregion = us-east-1\r\n# comentario externo\r\n";

pub(crate) struct Workspace {
    _directory: tempfile::TempDir,
    pub(crate) paths: Paths,
    cli: PathBuf,
    pub(crate) catalog: Catalog,
    pub(crate) connection: Connection,
}

impl Workspace {
    pub(crate) fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let paths = Paths {
            root: directory.path().join("catalog"),
            home: directory.path().join("home"),
            config: directory.path().join("config"),
        };
        fs::create_dir_all(&paths.home).unwrap();
        fs::write(paths.home.join(".grant-fixture-mode"), "normal").unwrap();
        fs::write(&paths.config, EXTERNAL).unwrap();
        fs::set_permissions(&paths.config, fs::Permissions::from_mode(0o640)).unwrap();
        fs::write(paths.home.join("credentials-sentinel"), "# intacto\n").unwrap();
        let cli = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("prototypes/aws-flow/fake_aws.py");
        let original = Catalog::default();
        let mut catalog = original.clone();
        let org = Organization {
            id: catalog::id(),
            name: "Xaldigital".into(),
            icon: "✦".into(),
            color: 0x2453A6,
        };
        catalog.onboarded = true;
        catalog.browser = Some(Browser::Chrome);
        catalog.selected = Some(org.id.clone());
        catalog.organizations.push(org.clone());
        paths.save(&original, &catalog).unwrap();
        let mut edited = catalog.clone();
        edited.organizations[0].name = "Xaldigital Equipo".into();
        edited.organizations[0].color = 0x6946A0;
        edited.organizations[0].icon = "◆".into();
        paths.save(&catalog, &edited).unwrap();
        catalog = paths.load().unwrap();
        assert_eq!(catalog, edited);
        assert_eq!(catalog.selected, Some(org.id.clone()));
        let base = catalog.clone();
        let id = catalog::id();
        let connection = Connection {
            id: id.clone(),
            session: format!("grant-{id}"),
            name: "Identity Center".into(),
            start_url: "https://grant-fixture.awsapps.com/start".into(),
            region: "us-west-2".into(),
            extra: Vec::new(),
        };
        catalog.connections.push(connection.clone());
        publication::publish(
            &paths,
            &base,
            &catalog,
            vec![Patch {
                before: None,
                after: Some(Section::session(&connection)),
            }],
        )
        .unwrap();
        Self {
            _directory: directory,
            paths,
            cli,
            catalog,
            connection,
        }
    }

    pub(crate) fn aws(&self) -> Aws {
        let cli = Cli::probe(self.cli.clone(), &Cancellation::default()).unwrap();
        assert!(cli.supports_pkce());
        Aws::new(self.paths.clone(), cli, Launcher::fixture(self.log()))
    }

    pub(crate) fn log(&self) -> PathBuf {
        self.paths.home.join("browser.log")
    }

    pub(crate) fn launches(&self) -> Vec<String> {
        fs::read_to_string(self.log())
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    pub(crate) fn mode(&self, mode: &str) {
        fs::write(self.paths.home.join(".grant-fixture-mode"), mode).unwrap();
    }

    pub(crate) fn expire(&self) {
        let hash = sha1_smol::Sha1::from(self.connection.session.as_bytes()).digest();
        let cache = self.paths.home.join(format!(".aws/sso/cache/{hash}.json"));
        let mut contents: serde_json::Value =
            serde_json::from_slice(&fs::read(&cache).unwrap()).unwrap();
        contents["expiresAt"] = "2001-01-01T00:00:00Z".into();
        fs::write(cache, serde_json::to_vec(&contents).unwrap()).unwrap();
    }

    pub(crate) fn profile(&self, role: &str, name: &str, browser: Option<Browser>) -> Profile {
        Profile {
            access: crate::catalog::Access::Sso,
            id: catalog::id(),
            connection: self.connection.id.clone(),
            organization: self.catalog.selected.clone(),
            alias: role.into(),
            cli_name: name.into(),
            account_id: "111122223333".into(),
            account_name: "Fixture Alpha".into(),
            role: role.into(),
            region: "us-east-1".into(),
            browser,
            external_session: None,
            extra: Vec::new(),
        }
    }

    pub(crate) fn save(&mut self, profile: Profile) {
        let mut next = self.catalog.clone();
        next.profiles.push(profile.clone());
        publication::publish(
            &self.paths,
            &self.catalog,
            &next,
            vec![
                Patch {
                    before: Some(Section::session(&self.connection)),
                    after: Some(Section::session(&self.connection)),
                },
                Patch {
                    before: None,
                    after: Some(Section::profile(&profile, &self.connection)),
                },
            ],
        )
        .unwrap();
        self.catalog = next;
    }
}

fn login(browser: Browser, cancel: &Cancellation) -> Login<'_> {
    Login {
        browser: Some(browser),
        cancel,
        waiting: &|| {},
    }
}

#[test]
fn first_launch_organization_two_profiles_and_independent_terminal() {
    let mut work = Workspace::new();
    let adapter = work.aws();
    let cancel = Cancellation::default();
    let chrome = login(Browser::Chrome, &cancel);
    assert_eq!(
        aws::session_status(&work.paths, &work.connection),
        SessionStatus::Missing
    );
    let accounts = adapter.accounts(&work.connection, None, chrome).unwrap();
    assert_eq!(accounts.len(), 2);
    assert_eq!(accounts[0].account_name, "Fixture Alpha");
    assert_eq!(accounts[0].account_id, "111122223333");
    assert_eq!(work.launches(), ["com.google.Chrome"]);
    assert!(
        adapter
            .roles(&work.connection, None, &accounts[1].account_id, chrome)
            .unwrap()
            .is_empty()
    );

    let roles = adapter
        .roles(&work.connection, None, &accounts[0].account_id, chrome)
        .unwrap();
    let first = work.profile(&roles[0].role_name, "xaldigital-prod-readonly", None);
    let second = work.profile(
        &roles[1].role_name,
        "xaldigital-prod-audit",
        Some(Browser::Safari),
    );
    for profile in [&first, &second] {
        work.save(profile.clone());
        let identity = adapter
            .verify(&work.connection, profile, false, chrome)
            .unwrap();
        assert_eq!(identity.account, profile.account_id);
        assert!(
            identity
                .arn
                .contains(&format!("AWSReservedSSO_{}_", profile.role))
        );
    }
    assert_eq!(work.launches(), ["com.google.Chrome"]);
    let safari = login(second.browser.or(work.catalog.browser).unwrap(), &cancel);
    adapter
        .verify(&work.connection, &second, true, safari)
        .unwrap();
    work.catalog.browser = Some(Browser::Firefox);
    for profile in [&first, &second] {
        let browser = profile.browser.or(work.catalog.browser).unwrap();
        adapter
            .verify(&work.connection, profile, true, login(browser, &cancel))
            .unwrap();
    }
    assert_eq!(
        work.launches(),
        [
            "com.google.Chrome",
            "com.apple.Safari",
            "org.mozilla.firefox",
            "com.apple.Safari"
        ]
    );
    drop(adapter);

    for profile in [&first, &second] {
        let output = Command::new("/bin/zsh")
            .args(["-f", "-c", "exec \"$@\"", "grant-terminal"])
            .arg(&work.cli)
            .args(["sts", "get-caller-identity", "--profile", &profile.cli_name])
            .env_clear()
            .env("HOME", &work.paths.home)
            .env("AWS_CONFIG_FILE", &work.paths.config)
            .env(
                "AWS_SHARED_CREDENTIALS_FILE",
                work.paths.home.join("credentials-sentinel"),
            )
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success());
        let identity: aws::Identity = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(identity.account, profile.account_id);
        assert!(
            identity
                .arn
                .contains(&format!("AWSReservedSSO_{}_", profile.role))
        );
    }
    let config = fs::read_to_string(&work.paths.config).unwrap();
    assert!(config.starts_with(EXTERNAL));
    assert_eq!(
        config
            .matches(&format!("sso_session = {}", work.connection.session))
            .count(),
        2
    );
    assert_eq!(
        fs::metadata(&work.paths.config).unwrap().mode() & 0o777,
        0o640
    );
    assert_eq!(
        fs::read_to_string(work.paths.home.join("credentials-sentinel")).unwrap(),
        "# intacto\n"
    );
}

#[test]
fn expiry_renews_once_and_non_session_errors_do_not_open_the_browser() {
    let mut work = Workspace::new();
    let adapter = work.aws();
    let cancel = Cancellation::default();
    let auth = login(Browser::Chrome, &cancel);
    adapter.accounts(&work.connection, None, auth).unwrap();
    let profile = work.profile("ReadOnly", "readonly", None);
    work.save(profile.clone());

    work.expire();
    assert_eq!(
        aws::session_status(&work.paths, &work.connection),
        SessionStatus::Expired
    );
    adapter.accounts(&work.connection, None, auth).unwrap();
    assert_eq!(work.launches().len(), 2);
    work.expire();
    work.mode("renew-native");
    adapter
        .accounts(&work.connection, Some(&profile), auth)
        .unwrap();
    assert_eq!(work.launches().len(), 2);
    assert_eq!(
        aws::session_status(&work.paths, &work.connection),
        SessionStatus::Ready
    );

    for (mode, expected) in [
        ("network", Error::Network),
        ("denied", Error::Denied),
        ("rejected", Error::Rejected),
    ] {
        work.mode(mode);
        assert_eq!(
            adapter.accounts(&work.connection, None, auth).err(),
            Some(expected)
        );
        assert_eq!(
            work.launches().len(),
            if mode == "rejected" { 3 } else { 2 }
        );
    }
    work.mode("empty");
    assert!(
        adapter
            .accounts(&work.connection, None, auth)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn cancelled_login_leaves_files_and_another_attempt_can_finish() {
    let work = Workspace::new();
    work.mode("cancel");
    let before = fs::read(&work.paths.config).unwrap();
    let adapter = work.aws();
    let cancel = Cancellation::default();
    thread::scope(|scope| {
        let worker = scope
            .spawn(|| adapter.accounts(&work.connection, None, login(Browser::Safari, &cancel)));
        let started = Instant::now();
        while work.launches().is_empty() && started.elapsed() < Duration::from_secs(5) {
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(work.launches(), ["com.apple.Safari"]);
        cancel.cancel();
        assert_eq!(worker.join().unwrap().err(), Some(Error::Cancelled));
    });
    assert_eq!(fs::read(&work.paths.config).unwrap(), before);
    assert_eq!(work.paths.load().unwrap(), work.catalog);
    work.mode("stderr-complete");
    assert_eq!(
        adapter
            .accounts(
                &work.connection,
                None,
                login(Browser::Chrome, &Cancellation::default())
            )
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn simultaneous_operations_share_a_login_and_waiter_can_cancel() {
    let work = Workspace::new();
    work.mode("slow-complete");
    let adapter = work.aws();
    let cancel = Cancellation::default();
    let barrier = Arc::new(Barrier::new(2));
    let waiter = Cancellation::default();
    let (started, entered) = mpsc::channel();
    thread::scope(|scope| {
        let leader = scope.spawn(|| {
            let waiting = || started.send(()).unwrap();
            adapter.accounts(
                &work.connection,
                None,
                Login {
                    waiting: &waiting,
                    ..login(Browser::Chrome, &cancel)
                },
            )
        });
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        let result = scope.spawn(|| {
            let waiting = || {
                barrier.wait();
            };
            adapter.accounts(
                &work.connection,
                None,
                Login {
                    waiting: &waiting,
                    ..login(Browser::Safari, &waiter)
                },
            )
        });
        barrier.wait();
        waiter.cancel();
        assert_eq!(result.join().unwrap().err(), Some(Error::Cancelled));
        assert_eq!(leader.join().unwrap().unwrap().len(), 2);
    });
    assert_eq!(work.launches(), ["com.google.Chrome"]);
}

#[test]
fn daemon_session_is_adopted_as_a_connection_without_reading_its_cache() {
    let work = Workspace::new();
    let mut config = fs::read_to_string(&work.paths.config).unwrap();
    config.push_str(&format!(
        "\n[sso-session sealed]\nsso_region = {}\nsso_start_url = {}\ncredential_storage = daemon\n\n[profile protected]\nsso_session = sealed\nsso_account_id = 111122223333\nsso_role_name = ReadOnly\n",
        work.connection.region, work.connection.start_url,
    ));
    fs::write(&work.paths.config, &config).unwrap();
    let found = crate::access::discover(&work.paths.config, &work.catalog, false).unwrap();
    assert_eq!(found.connections, ["sealed"]);
    let sealed = found
        .catalog
        .connections
        .iter()
        .find(|connection| connection.session == "sealed")
        .unwrap()
        .clone();
    assert_eq!(sealed.extra, ["credential_storage = daemon"]);
    let protected = found
        .catalog
        .profiles
        .iter()
        .find(|profile| profile.cli_name == "protected")
        .unwrap()
        .clone();
    assert_eq!(protected.access, catalog::Access::Sso);
    assert_eq!(protected.connection, sealed.id);
    publication::publish(&work.paths, &work.catalog, &found.catalog, found.patches).unwrap();
    let adopted = fs::read_to_string(&work.paths.config).unwrap();
    // The fixture config uses CRLF, so Grant writes the same line endings.
    assert!(adopted.contains(&format!(
        "[sso-session sealed]\r\n# Grant {}\r\n",
        sealed.id
    )));
    assert!(adopted.contains("credential_storage = daemon"));
    assert_eq!(
        aws::session_status(&work.paths, &sealed),
        SessionStatus::Managed
    );
    let result = work.aws().accounts(
        &sealed,
        None,
        login(Browser::Chrome, &Cancellation::default()),
    );
    assert_eq!(result.err(), Some(Error::Daemon));
    assert!(work.launches().is_empty());
}

fn assume_profile(work: &Workspace, name: &str, source: catalog::Source) -> Profile {
    let mut profile = work.profile("Audit", name, Some(Browser::Safari));
    profile.connection.clear();
    profile.account_name.clear();
    profile.account_id = "012345678901".into();
    profile.access = catalog::Access::Assume {
        source,
        role_arn: "arn:aws:iam::012345678901:role/test/Audit".into(),
    };
    profile
}

fn grant_source(profile: &Profile) -> catalog::Source {
    catalog::Source::Grant {
        id: profile.id.clone(),
    }
}

fn external_source(work: &Workspace, name: &str) -> catalog::Source {
    catalog::Source::External {
        name: name.into(),
        config: crate::access::config_path(&work.paths.config),
    }
}

fn publish_access(
    work: &mut Workspace,
    before: Option<&Profile>,
    after: Option<Profile>,
) -> Result<(), String> {
    let mut next = work.catalog.clone();
    if let Some(before) = before {
        next.profiles.retain(|profile| profile.id != before.id);
    }
    if let Some(after) = &after {
        next.profiles.push(after.clone());
    }
    let before = before
        .map(|profile| crate::access::section(&work.catalog, profile))
        .transpose()?
        .flatten();
    let after = after
        .as_ref()
        .map(|profile| crate::access::section(&next, profile))
        .transpose()?
        .flatten();
    publication::publish(
        &work.paths,
        &work.catalog,
        &next,
        vec![Patch { before, after }],
    )?;
    work.catalog = next;
    Ok(())
}

#[test]
fn v1_migration_keeps_sso_and_iam_is_local_with_an_exact_firefox_url() {
    use crate::access::{choices, iam_url};
    use catalog::Access;

    let mut work = Workspace::new();
    let sso = work.profile("ReadOnly", "source", None);
    work.save(sso.clone());
    let mut previous = serde_json::to_value(&work.catalog).unwrap();
    previous["version"] = 1.into();
    previous["profiles"][0]
        .as_object_mut()
        .unwrap()
        .remove("access");
    // Versions 1 and 2 kept the organization on the connection.
    let organization = previous["profiles"][0]
        .as_object_mut()
        .unwrap()
        .remove("organization")
        .unwrap();
    assert!(organization.is_string());
    previous["connections"][0]["organization"] = organization;
    catalog::write_json(&work.paths.catalog(), &previous).unwrap();
    assert_eq!(work.paths.load().unwrap(), work.catalog);
    let original = fs::read(&work.paths.config).unwrap();

    let mut iam = work.profile("", "", None);
    iam.access = Access::Iam;
    iam.alias = "Acceso IAM".into();
    iam.connection.clear();
    iam.account_id = "012345678901".into();
    let mut next = work.catalog.clone();
    next.profiles.push(iam.clone());
    work.paths.save(&work.catalog, &next).unwrap();
    assert_eq!(work.paths.load().unwrap().profile(&iam.id), Some(&iam));
    assert!(iam.cli_name().is_none());
    assert!(
        !choices(&work.paths.config, &next, None)
            .unwrap()
            .iter()
            .any(|choice| choice.source == grant_source(&iam))
    );

    let cancel = Cancellation::default();
    assert!(
        work.aws()
            .verify(
                &work.connection,
                &sso,
                false,
                login(Browser::Chrome, &cancel)
            )
            .is_ok()
    );
    let launcher = Launcher::fixture(work.log());
    launcher.activate_firefox(&cancel).unwrap();
    assert_eq!(
        work.launches(),
        ["com.google.Chrome", "org.mozilla.firefox"]
    );
    for invalid in [
        "123",
        "1234567890123",
        "01234567890x",
        "０12345678901",
        "012345678901/",
    ] {
        assert!(iam_url(invalid).is_err());
    }

    let mut edited = next.clone();
    let edited_iam = edited.profiles.last_mut().unwrap();
    edited_iam.account_id = "109876543210".into();
    edited_iam.alias = "Editado".into();
    work.paths.save(&next, &edited).unwrap();
    assert_eq!(
        work.paths.load().unwrap().profile(&iam.id).unwrap().alias,
        "Editado"
    );
    work.paths.save(&edited, &work.catalog).unwrap();
    assert!(work.paths.load().unwrap().profile(&iam.id).is_none());
    assert_eq!(fs::read(&work.paths.config).unwrap(), original);
}

#[test]
fn assume_from_sso_verifies_in_grant_and_terminal_and_can_renew_once() {
    let mut work = Workspace::new();
    let source = work.profile("ReadOnly", "sso-origin", Some(Browser::Chrome));
    work.save(source.clone());
    let assume = assume_profile(&work, "audit", grant_source(&source));
    publish_access(&mut work, None, Some(assume.clone())).unwrap();
    let cancel = Cancellation::default();
    let aws = work.aws();
    let run = |work: &Workspace, login| aws.verify_assume(&work.catalog, &assume, login);
    let safari = login(Browser::Safari, &cancel);
    let identity = run(&work, safari).unwrap();
    assert_eq!(identity.account, "012345678901");
    assert_eq!(
        identity.arn,
        "arn:aws:sts::012345678901:assumed-role/Audit/fixture"
    );

    let terminal = Command::new(&work.cli)
        .env("HOME", &work.paths.home)
        .env("AWS_CONFIG_FILE", &work.paths.config)
        .env(
            "AWS_SHARED_CREDENTIALS_FILE",
            work.paths.home.join("credentials-sentinel"),
        )
        .args(["sts", "get-caller-identity", "--profile", "audit"])
        .output()
        .unwrap();
    assert!(terminal.status.success());
    let terminal: serde_json::Value = serde_json::from_slice(&terminal.stdout).unwrap();
    assert_eq!(terminal["Arn"], identity.arn);

    work.expire();
    work.mode("renew-native");
    assert_eq!(run(&work, safari).unwrap().arn, identity.arn);
    assert_eq!(work.launches(), ["com.apple.Safari"]);

    work.expire();
    work.mode("normal");
    assert!(run(&work, safari).is_ok());
    assert_eq!(work.launches(), ["com.apple.Safari", "com.apple.Safari"]);

    for (mode, expected) in [
        ("network", Error::Network),
        ("denied", Error::Denied),
        ("source-auth", Error::SourceAuth),
        ("wrong-role", Error::Identity),
    ] {
        work.mode(mode);
        assert_eq!(run(&work, safari).err(), Some(expected));
    }
    assert_eq!(work.launches().len(), 2);
    work.mode("normal");
    assert!(run(&work, safari).is_ok());
}

#[test]
fn assume_cancellation_preserves_files_and_retries() {
    let mut work = Workspace::new();
    let source = work.profile("ReadOnly", "sso-origin", None);
    work.save(source.clone());
    let assume = assume_profile(&work, "audit", grant_source(&source));
    publish_access(&mut work, None, Some(assume.clone())).unwrap();
    let config = fs::read(&work.paths.config).unwrap();
    let catalog = fs::read(work.paths.catalog()).unwrap();
    work.mode("cancel");
    let cancel = Cancellation::default();
    let aws = work.aws();
    thread::scope(|scope| {
        let attempt = scope
            .spawn(|| aws.verify_assume(&work.catalog, &assume, login(Browser::Firefox, &cancel)));
        let deadline = Instant::now() + Duration::from_secs(5);
        while work.launches().is_empty() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(work.launches(), ["org.mozilla.firefox"]);
        cancel.cancel();
        assert_eq!(attempt.join().unwrap().err(), Some(Error::Cancelled));
    });
    assert_eq!(fs::read(&work.paths.config).unwrap(), config);
    assert_eq!(fs::read(work.paths.catalog()).unwrap(), catalog);
    work.mode("normal");
    assert!(
        aws.verify_assume(
            &work.catalog,
            &assume,
            login(Browser::Firefox, &Cancellation::default())
        )
        .is_ok()
    );
}

#[test]
fn destinations_and_dependencies_are_checked_before_publication() {
    use crate::access::role_arn;

    let mut work = Workspace::new();
    let source = work.profile("ReadOnly", "source", None);
    work.save(source.clone());
    let first = assume_profile(&work, "audit", grant_source(&source));
    publish_access(&mut work, None, Some(first.clone())).unwrap();
    let second = assume_profile(&work, "chain", grant_source(&first));
    publish_access(&mut work, None, Some(second.clone())).unwrap();
    let original = fs::read(&work.paths.config).unwrap();

    let mut cycle = assume_profile(&work, "audit", grant_source(&second));
    cycle.id = first.id.clone();
    assert!(
        publish_access(&mut work, Some(&first), Some(cycle))
            .unwrap_err()
            .contains("ciclo")
    );
    assert!(
        publish_access(&mut work, Some(&source), None)
            .unwrap_err()
            .contains("audit")
    );
    let duplicate = assume_profile(&work, "otro", grant_source(&first));
    assert!(
        publish_access(&mut work, None, Some(duplicate))
            .unwrap_err()
            .contains("ya existe")
    );
    assert_eq!(fs::read(&work.paths.config).unwrap(), original);
    assert!(!publication::pending(&work.paths).unwrap());

    let standard = "arn:aws:iam::012345678901:role/Audit";
    assert_eq!(role_arn("012345678901", "Audit", "").unwrap(), standard);
    let path = "arn:aws:iam::012345678901:role/test/Audit";
    assert_eq!(role_arn("012345678901", "Audit", "/test/").unwrap(), path);
    assert_eq!(role_arn("012345678901", "Audit", path).unwrap(), path);
    for invalid in [
        "arn:aws-cn:iam::012345678901:role/Audit",
        "arn:aws:iam::012345678902:role/Audit",
        "arn:aws:iam::012345678901:role/OtherAudit",
        "arn:aws:iam::012345678901:user/Audit",
        "/test",
        "/test\n/",
    ] {
        assert!(role_arn("012345678901", "Audit", invalid).is_err());
    }

    publish_access(&mut work, Some(&second), None).unwrap();
    publish_access(&mut work, Some(&first), None).unwrap();
    publish_access(&mut work, Some(&source), None).unwrap();
    let content = fs::read_to_string(&work.paths.config).unwrap();
    assert!(content.starts_with(EXTERNAL));
    assert!(!content.contains("[profile source]"));
}

#[test]
fn external_sources_can_be_repaired_and_dependencies_outside_grant_are_protected() {
    let mut work = Workspace::new();
    let source = work.profile("ReadOnly", "source", None);
    work.save(source.clone());
    let config = fs::read_to_string(&work.paths.config).unwrap()
        + "\r\n[profile external]\r\ncredential_process = /path/to/provider\r\n[profile mfa]\r\nmfa_serial = arn:aws:iam::012345678901:mfa/test\r\nsource_profile = source\r\nrole_arn = arn:aws:iam::012345678901:role/MFA\r\n";
    fs::write(&work.paths.config, &config).unwrap();
    let choices = crate::access::choices(&work.paths.config, &work.catalog, None).unwrap();
    assert!(
        choices
            .iter()
            .any(|choice| choice.source == external_source(&work, "external"))
    );
    assert!(
        !choices
            .iter()
            .any(|choice| choice.source == external_source(&work, "mfa"))
    );
    assert!(
        publish_access(&mut work, Some(&source), None)
            .unwrap_err()
            .contains("mfa")
    );
    let assume = assume_profile(&work, "audit", external_source(&work, "external"));
    publish_access(&mut work, None, Some(assume.clone())).unwrap();
    let saved = fs::read_to_string(&work.paths.config).unwrap();
    assert!(saved.starts_with(&config));

    let aws = work.aws();
    let cancel = Cancellation::default();
    let firefox = login(Browser::Firefox, &cancel);
    work.mode("process-error");
    assert_eq!(
        aws.verify_assume(&work.catalog, &assume, firefox).err(),
        Some(Error::SourceProcess)
    );
    let missing = saved.replace("[profile external]", "[profile renamed]");
    fs::write(&work.paths.config, &missing).unwrap();
    assert_eq!(
        aws.verify_assume(&work.catalog, &assume, firefox).err(),
        Some(Error::SourceMissing("external".into()))
    );
    assert!(work.launches().is_empty());

    let mut repaired = assume_profile(&work, "audit", grant_source(&source));
    repaired.id = assume.id.clone();
    repaired.alias = "Renamed alias".into();
    repaired.account_id = "123456789012".into();
    repaired.role = "NewRole".into();
    repaired.browser = Some(Browser::Chrome);
    if let catalog::Access::Assume { role_arn, .. } = &mut repaired.access {
        *role_arn = crate::access::role_arn(&repaired.account_id, &repaired.role, "").unwrap();
    }
    publish_access(&mut work, Some(&assume), Some(repaired.clone())).unwrap();
    assert_eq!(
        work.paths.load().unwrap().profile(&assume.id),
        Some(&repaired)
    );
    let updated = fs::read_to_string(&work.paths.config).unwrap();
    assert!(
        updated.contains(
            "source_profile = source\r\nrole_arn = arn:aws:iam::123456789012:role/NewRole"
        )
    );
    assert!(updated.contains("[profile renamed]\r\ncredential_process = /path/to/provider"));
    let tampered = updated.replace("role/NewRole", "role/Modified");
    fs::write(&work.paths.config, &tampered).unwrap();
    assert!(
        matches!(aws.verify_assume(&work.catalog, &repaired, firefox), Err(Error::Config(message)) if message.contains("cambió fuera"))
    );
    assert!(publish_access(&mut work, Some(&repaired), None).is_err());
    assert_eq!(fs::read_to_string(&work.paths.config).unwrap(), tampered);
}

#[test]
fn external_sso_origin_renews_without_taking_ownership() {
    let mut work = Workspace::new();
    let external = format!(
        "\r\n[profile \"external:sso\"]\r\nsso_session = {}\r\nsso_account_id = 111122223333\r\nsso_role_name = ReadOnly\r\n",
        work.connection.session
    );
    let existing = fs::read_to_string(&work.paths.config).unwrap();
    fs::write(&work.paths.config, existing + &external).unwrap();
    let assume = assume_profile(&work, "audit", external_source(&work, "external:sso"));
    publish_access(&mut work, None, Some(assume.clone())).unwrap();
    let published = fs::read(&work.paths.config).unwrap();

    let aws = work.aws();
    let cancel = Cancellation::default();
    assert!(
        aws.verify_assume(&work.catalog, &assume, login(Browser::Chrome, &cancel))
            .is_ok()
    );
    work.expire();
    assert!(
        aws.verify_assume(&work.catalog, &assume, login(Browser::Firefox, &cancel))
            .is_ok()
    );
    assert_eq!(
        work.launches(),
        ["com.google.Chrome", "org.mozilla.firefox"]
    );
    assert_eq!(fs::read(&work.paths.config).unwrap(), published);
}

#[test]
fn config_is_adopted_into_connections_and_unsorted_and_stays_usable_from_the_terminal() {
    let mut work = Workspace::new();
    let existing = fs::read_to_string(&work.paths.config).unwrap();
    let imported = format!(
        "\r\n[sso-session   corp]\r\nsso_start_url = {}\r\n# región del portal\r\nsso_region = {}\r\nsso_registration_scopes = sso:account:access\r\n\r\n[profile corp-read]\r\nsso_account_id = 111122223333\r\nsso_session = corp\r\nsso_role_name = ReadOnly\r\noutput = json\r\n\r\n[profile audit]\r\nsource_profile = corp-read\r\nrole_arn = arn:aws:iam::012345678901:role/test/Audit\r\n\r\n[profile tool]\r\ncredential_process = /path/to/provider\r\n",
        work.connection.start_url, work.connection.region,
    );
    fs::write(&work.paths.config, existing + &imported).unwrap();

    let found = crate::access::discover(&work.paths.config, &work.catalog, false).unwrap();
    assert_eq!(found.connections, ["corp"]);
    assert!(found.skipped.is_empty(), "{:?}", found.skipped);
    assert_eq!(
        found.profiles,
        [
            ("audit".to_string(), "AssumeRole".to_string()),
            ("corp-read".into(), "Identity Center".into()),
            ("otro".into(), "Credenciales locales".into()),
            ("tool".into(), "Proceso externo".into()),
        ]
    );
    let next = found.catalog.clone();
    let by_name = |name: &str| {
        next.profiles
            .iter()
            .find(|profile| profile.cli_name == name)
            .unwrap()
            .clone()
    };
    let corp = next
        .connections
        .iter()
        .find(|connection| connection.session == "corp")
        .unwrap()
        .clone();
    let read = by_name("corp-read");
    let audit = by_name("audit");
    let tool = by_name("tool");
    assert_eq!(read.connection, corp.id);
    assert_eq!(read.extra, ["output = json"]);
    assert_eq!(
        audit.access,
        catalog::Access::Assume {
            source: grant_source(&read),
            role_arn: "arn:aws:iam::012345678901:role/test/Audit".into(),
        }
    );
    assert!(
        [&read, &audit, &tool]
            .iter()
            .all(|profile| profile.organization.is_none())
    );

    publication::publish(&work.paths, &work.catalog, &next, found.patches).unwrap();
    work.catalog = next;
    let adopted = fs::read_to_string(&work.paths.config).unwrap();
    let cancel = Cancellation::default();
    assert_eq!(
        work.aws()
            .console_credentials(&work.catalog, &tool, login(Browser::Chrome, &cancel))
            .err()
            .map(|error| error.to_string()),
        Some(Error::LongTermKeys.to_string())
    );
    assert!(adopted.contains(&format!("[sso-session corp]\r\n# Grant {}\r\n", corp.id)));
    assert!(adopted.contains("# región del portal"));
    assert!(adopted.contains(&format!(
        "[profile corp-read]\r\n# Grant {}\r\nsso_session = corp\r\nsso_account_id = 111122223333\r\nsso_role_name = ReadOnly\r\noutput = json\r\n",
        read.id
    )));
    assert!(adopted.contains(&format!(
        "[profile tool]\r\n# Grant {}\r\ncredential_process = /path/to/provider\r\n",
        tool.id
    )));
    assert!(adopted.starts_with("# config preexistente\r\n[profile otro]\r\n# Grant "));
    let again = crate::access::discover(&work.paths.config, &work.catalog, false).unwrap();
    assert!(again.is_empty() && again.skipped.is_empty());

    // The adopted AssumeRole renews its Identity Center source like Grant's own.
    let aws = work.aws();
    let cancel = Cancellation::default();
    aws.verify_assume(&work.catalog, &audit, login(Browser::Chrome, &cancel))
        .unwrap();
    assert_eq!(work.launches(), ["com.google.Chrome"]);
    let identity = aws
        .verify_chain(&work.catalog, &tool, login(Browser::Chrome, &cancel))
        .unwrap();
    assert_eq!(identity.account, "444455556666");

    // Owned now: editing keeps the extra keys and deleting removes the section.
    let mut edited = read.clone();
    edited.region = "eu-west-1".into();
    publish_access(&mut work, Some(&read), Some(edited)).unwrap();
    let config = fs::read_to_string(&work.paths.config).unwrap();
    assert!(config.contains("region = eu-west-1\r\noutput = json\r\n"));
    publish_access(&mut work, Some(&tool), None).unwrap();
    let config = fs::read_to_string(&work.paths.config).unwrap();
    assert!(!config.contains("[profile tool]") && !config.contains("credential_process"));
    assert!(
        crate::access::discover(&work.paths.config, &work.catalog, false)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn console_credentials_reuse_the_cli_session_and_renew_it_once_when_expired() {
    let mut work = Workspace::new();
    let adapter = work.aws();
    let cancel = Cancellation::default();
    let auth = login(Browser::Chrome, &cancel);
    adapter.accounts(&work.connection, None, auth).unwrap();
    let profile = work.profile("ReadOnly", "readonly", None);
    work.save(profile.clone());
    let launches = work.launches().len();

    let credentials = adapter
        .console_credentials(&work.catalog, &profile, auth)
        .unwrap();
    assert_eq!(credentials.access_key_id, "ASIAFIXTURE");
    assert_eq!(
        credentials.session_token,
        format!(
            "fixture-{}-AWSReservedSSO_ReadOnly_abcd",
            profile.account_id
        )
    );
    assert_eq!(
        work.launches().len(),
        launches,
        "a live session needs no login"
    );

    work.expire();
    adapter
        .console_credentials(&work.catalog, &profile, auth)
        .unwrap();
    assert_eq!(
        work.launches().len(),
        launches + 1,
        "an expired session renews once"
    );
    assert_eq!(
        aws::session_status(&work.paths, &work.connection),
        SessionStatus::Ready
    );

    work.mode("cli-error");
    work.expire();
    assert!(
        adapter
            .console_credentials(&work.catalog, &profile, auth)
            .is_err()
    );
}
