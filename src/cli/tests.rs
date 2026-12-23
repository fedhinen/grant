use std::{
    cell::RefCell,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command as Process,
};

use super::{
    Command, Failure, Mode, Options, Tools,
    install::{self, Layout, State},
    parse, picker, run,
    shell::{self, Shell},
};
use crate::{
    browser::{Browser, Launcher},
    catalog::{Access, Catalog, Organization, Profile},
    process::Cancellation,
    publication,
    tests::Workspace,
};

fn args(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}

fn options(mode: Mode, name: Option<&str>) -> Options {
    Options {
        mode,
        shell: Some(Shell::Zsh),
        name: name.map(str::to_owned),
    }
}

#[test]
fn arguments_choose_the_mode_and_join_names_with_spaces() {
    assert_eq!(
        parse(&args("")).unwrap(),
        Command::Run(Options {
            mode: Mode::Env,
            shell: None,
            name: None
        })
    );
    assert_eq!(
        parse(&args("-b --shell fish Producción lectura")).unwrap(),
        Command::Run(Options {
            mode: Mode::Browser,
            shell: Some(Shell::Fish),
            name: Some("Producción lectura".into())
        })
    );
    assert_eq!(
        parse(&args("--shell=bash -- -raro")).unwrap(),
        Command::Run(Options {
            mode: Mode::Env,
            shell: Some(Shell::Bash),
            name: Some("-raro".into())
        })
    );
    assert_eq!(parse(&args("-h")).unwrap(), Command::Help);
    assert!(parse(&args("--shell tcsh")).is_err());
    assert!(parse(&args("-x")).is_err());
}

const TRICKY: &str = "a'b\"c $HOME `id` \\n\nfin";

/// Evaluates the script in a real shell and prints the variables it set.
fn evaluate(program: &str, args: &[&str], script: &str) -> Option<String> {
    let output = Process::new(program)
        .args(args)
        .arg(script)
        .env("AWS_ACCESS_KEY_ID", "previo")
        .env("AWS_REGION", "previa")
        .output()
        .ok()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Some(String::from_utf8(output.stdout).unwrap())
}

#[test]
fn every_shell_receives_values_verbatim_and_drops_the_previous_profile() {
    let values = [("AWS_SESSION_TOKEN", TRICKY), ("AWS_PROFILE", "x-prod")];
    let posix = shell::script(Shell::Zsh, &values).unwrap();
    for program in ["/bin/zsh", "/bin/bash", "/bin/sh"] {
        let shown = evaluate(
            program,
            &["-c"],
            &format!(
                "{posix}\nprintf '%s|%s|%s|%s' \"$AWS_SESSION_TOKEN\" \"$AWS_PROFILE\" \"${{AWS_ACCESS_KEY_ID-unset}}\" \"${{AWS_REGION-unset}}\""
            ),
        )
        .unwrap();
        assert_eq!(shown, format!("{TRICKY}|x-prod|unset|unset"), "{program}");
    }
    let fish = shell::script(Shell::Fish, &values).unwrap();
    let fish_bin = ["/opt/homebrew/bin/fish", "/usr/local/bin/fish"]
        .into_iter()
        .find(|path| Path::new(path).exists());
    if let Some(program) = fish_bin {
        let shown = evaluate(
            program,
            &["--no-config", "-c"],
            &format!(
                "{fish}\nprintf '%s|%s|%s' \"$AWS_SESSION_TOKEN\" \"$AWS_PROFILE\" (set -q AWS_ACCESS_KEY_ID; and echo set; or echo unset)"
            ),
        )
        .unwrap();
        assert_eq!(shown, format!("{TRICKY}|x-prod|unset"));
    }
    assert!(fish.contains(r"set -gx AWS_SESSION_TOKEN 'a\'b"));
    assert!(shell::script(Shell::Zsh, &[("AWS_PROFILE", "a\0b")]).is_err());
}

fn sample_catalog() -> Catalog {
    let org = |id: &str, name: &str| Organization {
        id: id.into(),
        name: name.into(),
        icon: "◆".into(),
        color: 0,
    };
    let profile = |id: &str, org: Option<&str>, alias: &str, cli: &str, access: Access| Profile {
        access,
        id: id.into(),
        organization: org.map(str::to_owned),
        connection: String::new(),
        alias: alias.into(),
        cli_name: cli.into(),
        account_id: "111122223333".into(),
        account_name: String::new(),
        role: "ReadOnly".into(),
        region: String::new(),
        browser: None,
        external_session: None,
        extra: Vec::new(),
    };
    Catalog {
        onboarded: true,
        organizations: vec![org("b", "Beta"), org("a", "Alfa")],
        profiles: vec![
            profile("p1", None, "Suelto", "suelto", Access::Sso),
            profile("p2", Some("a"), "Producción", "alfa-prod", Access::Sso),
            profile("p3", Some("b"), "Producción", "beta-prod", Access::Sso),
            profile("p4", Some("b"), "Facturación", "", Access::Iam),
        ],
        ..Catalog::default()
    }
}

#[test]
fn names_resolve_by_cli_name_then_alias_and_ambiguity_opens_the_picker() {
    let catalog = sample_catalog();
    let never = &mut |_: &[picker::Entry], _: &str| -> Result<Option<String>, String> {
        panic!("no picker expected")
    };
    let mut id = |name: &str, mode| {
        super::choose(&catalog, &options(mode, Some(name)), never).map(|profile| profile.id.clone())
    };
    assert_eq!(id("beta-prod", Mode::Env).unwrap(), "p3");
    assert_eq!(id("SUELTO", Mode::Env).unwrap(), "p1");
    assert_eq!(id("facturación", Mode::Browser).unwrap(), "p4");
    let Err(Failure::Message(iam)) = id("Facturación", Mode::Env) else {
        panic!("IAM web has no terminal credentials");
    };
    assert!(iam.contains("grant -b"));
    let Err(Failure::Message(missing)) = id("prod", Mode::Env) else {
        panic!("a partial name is not a match");
    };
    assert!(
        missing.contains("alfa-prod") && missing.contains("beta-prod"),
        "{missing}"
    );

    // Two profiles named the same: the picker offers only those two.
    let seen = RefCell::new(Vec::new());
    let mut pick = |entries: &[picker::Entry], _: &str| -> Result<Option<String>, String> {
        seen.replace(entries.iter().map(|entry| entry.id.clone()).collect());
        Ok(Some("p2".into()))
    };
    let chosen = super::choose(&catalog, &options(Mode::Env, Some("producción")), &mut pick);
    assert_eq!(chosen.unwrap().id, "p2");
    assert_eq!(*seen.borrow(), ["p3", "p2"]);
}

#[test]
fn the_list_groups_by_organization_in_sidebar_order_and_hides_iam_for_the_terminal() {
    let catalog = sample_catalog();
    let groups = |mode| {
        let shown = RefCell::new(Vec::new());
        let mut pick = |entries: &[picker::Entry], _: &str| -> Result<Option<String>, String> {
            shown.replace(
                entries
                    .iter()
                    .map(|entry| format!("{}/{}", entry.group, entry.title))
                    .collect::<Vec<_>>(),
            );
            Ok(None)
        };
        assert_eq!(
            super::choose(&catalog, &options(mode, None), &mut pick).err(),
            Some(Failure::Cancelled)
        );
        shown.into_inner()
    };
    assert_eq!(
        groups(Mode::Env),
        ["Beta/Producción", "Alfa/Producción", "Sin organizar/Suelto"]
    );
    assert_eq!(
        groups(Mode::Browser),
        [
            "Beta/Facturación",
            "Beta/Producción",
            "Alfa/Producción",
            "Sin organizar/Suelto"
        ]
    );
    let entries = super::entries(&catalog, &catalog.profiles.iter().collect::<Vec<_>>());
    let matched: Vec<&str> = picker::filter(&entries, "beta prod")
        .into_iter()
        .map(|index| entries[index].id.as_str())
        .collect();
    assert_eq!(matched, ["p3"]);
}

fn tools(work: &Workspace) -> Tools {
    Tools {
        paths: work.paths.clone(),
        aws: Some(work.aws()),
        launcher: Launcher::fixture(work.log()),
    }
}

fn run_cli(work: &Workspace, options: &Options) -> (Result<(), Failure>, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let result = run(
        options,
        &tools(work),
        &Cancellation::default(),
        &mut out,
        &mut err,
        &mut |_, _| panic!("no picker expected"),
    );
    (
        result,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

#[test]
fn grant_signs_in_with_the_profile_browser_when_needed_and_then_exports() {
    let mut work = Workspace::new();
    let profile = work.profile("ReadOnly", "alpha-read", Some(Browser::Safari));
    work.save(profile.clone());
    let wanted = options(Mode::Env, Some("alpha-read"));

    // No session yet: logs in with the profile's browser, not the default.
    let (result, out, err) = run_cli(&work, &wanted);
    result.unwrap();
    assert_eq!(work.launches(), ["com.apple.Safari"]);
    assert!(out.starts_with("unset AWS_ACCESS_KEY_ID\n"), "{out}");
    for line in [
        "export AWS_ACCESS_KEY_ID='ASIAFIXTURE'",
        "export AWS_SESSION_TOKEN='fixture-111122223333-AWSReservedSSO_ReadOnly_abcd'",
        "export AWS_CREDENTIAL_EXPIRATION='2099-01-01T00:00:00Z'",
        "export AWS_PROFILE='alpha-read'",
        "export AWS_REGION='us-east-1'",
        "export AWS_DEFAULT_REGION='us-east-1'",
    ] {
        assert!(out.lines().any(|out| out == line), "{line}\n{out}");
    }
    assert!(
        err.contains("«ReadOnly» activo") && err.contains("vence a las"),
        "{err}"
    );

    // A live session needs no browser.
    run_cli(&work, &wanted).0.unwrap();
    assert_eq!(work.launches().len(), 1);

    // An expired one renews once and continues with the export.
    work.expire();
    let (result, out, _) = run_cli(&work, &wanted);
    result.unwrap();
    assert_eq!(work.launches(), ["com.apple.Safari", "com.apple.Safari"]);
    assert!(out.contains("export AWS_SESSION_TOKEN="));

    // A failed login exports nothing.
    work.expire();
    work.mode("cli-error");
    let (result, out, _) = run_cli(&work, &wanted);
    assert!(matches!(result, Err(Failure::Message(_))));
    assert!(out.is_empty());
}

#[test]
fn permanent_keys_stay_in_the_aws_config_and_the_console_writes_nothing_to_stdout() {
    let mut work = Workspace::new();
    let existing = fs::read_to_string(&work.paths.config).unwrap();
    fs::write(
        &work.paths.config,
        existing + "\n[profile tool]\ncredential_process = /path/to/provider\n",
    )
    .unwrap();
    let found = crate::access::discover(&work.paths.config, &work.catalog, false).unwrap();
    publication::publish(&work.paths, &work.catalog, &found.catalog, found.patches).unwrap();
    work.catalog = found.catalog;

    let (result, out, err) = run_cli(&work, &options(Mode::Env, Some("tool")));
    result.unwrap();
    assert!(out.contains("export AWS_PROFILE='tool'"));
    assert!(!out.contains("AKIAFIXTURE") && !out.contains("fixture-secret"));
    assert!(!out.contains("export AWS_ACCESS_KEY_ID"));
    assert!(err.contains("claves permanentes"), "{err}");

    // Without Grant Containers an SSO console opens the portal in Firefox.
    let profile = work.profile("ReadOnly", "alpha-read", None);
    work.save(profile);
    let (result, out, err) = run_cli(&work, &options(Mode::Browser, Some("alpha-read")));
    result.unwrap();
    assert!(out.is_empty());
    assert!(err.contains("pestaña normal"), "{err}");
    assert_eq!(work.launches(), ["org.mozilla.firefox"]);

    // A catalog that never finished onboarding sends the person to Grant.
    let mut fresh = work.catalog.clone();
    fresh.onboarded = false;
    work.paths.save(&work.catalog, &fresh).unwrap();
    let (result, _, _) = run_cli(&work, &options(Mode::Env, Some("tool")));
    assert!(matches!(result, Err(Failure::Message(message)) if message.contains("Abre Grant")));
}

struct Home {
    _directory: tempfile::TempDir,
    layout: Layout,
}

/// A HOME with an executable that prints a known export, standing in for
/// `grant --cli`.
fn home(fish: bool) -> Home {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    fs::create_dir_all(&home).unwrap();
    if fish {
        fs::create_dir_all(home.join(".config/fish")).unwrap();
    }
    let executable = directory.path().join("Grant App/grant");
    fs::create_dir_all(executable.parent().unwrap()).unwrap();
    fs::write(
        &executable,
        "#!/bin/sh\n[ \"$1\" = --cli ] || exit 9\nshift\nprintf 'export GRANT_SEEN=%s\\n' \"'$*'\"\n",
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
    Home {
        layout: Layout {
            root: home.join("Library/Application Support/Grant/cli"),
            zdotdir: None,
            config_home: home.join(".config"),
            login_shell: Some("zsh".into()),
            executable,
            home,
        },
        _directory: directory,
    }
}

#[test]
fn installing_adds_one_block_per_rc_file_and_uninstalling_restores_it() {
    let Home { layout, _directory } = home(true);
    let original = "# mío\nexport PATH=/opt/bin:$PATH\n";
    fs::write(layout.home.join(".zshrc"), original).unwrap();
    fs::set_permissions(
        layout.home.join(".zshrc"),
        fs::Permissions::from_mode(0o640),
    )
    .unwrap();
    // A dotfile manager keeps the real .bashrc elsewhere.
    let dotfiles = layout.home.join("dotfiles");
    fs::create_dir_all(&dotfiles).unwrap();
    fs::write(dotfiles.join("bashrc"), "alias ll='ls -l'").unwrap();
    symlink(dotfiles.join("bashrc"), layout.home.join(".bashrc")).unwrap();

    assert_eq!(install::status(&layout).state, State::Missing);
    let status = install::install(&layout).unwrap();
    assert_eq!(status.state, State::Installed);
    assert_eq!(status.shells, [Shell::Zsh, Shell::Bash, Shell::Fish]);
    let zshrc = fs::read_to_string(layout.home.join(".zshrc")).unwrap();
    assert!(zshrc.starts_with(original));
    install::install(&layout).unwrap();
    assert_eq!(
        fs::read_to_string(layout.home.join(".zshrc")).unwrap(),
        zshrc
    );
    assert_eq!(zshrc.matches("# >>> grant >>>").count(), 1);
    assert_eq!(
        fs::metadata(layout.home.join(".zshrc"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o640
    );
    assert!(layout.home.join(".bashrc").is_symlink());
    assert!(
        fs::read_to_string(dotfiles.join("bashrc"))
            .unwrap()
            .contains("grant.bash")
    );
    assert!(!layout.home.join(".bash_profile").exists());
    assert!(
        layout
            .home
            .join(".config/fish/functions/grant.fish")
            .is_file()
    );

    // The shell function evaluates what the executable prints.
    for (program, rc) in [("/bin/zsh", ".zshrc"), ("/bin/bash", ".bashrc")] {
        let output = Process::new(program)
            .arg("-c")
            .arg(format!(
                ". \"$HOME/{rc}\"; grant -b mi perfil && printf '%s' \"$GRANT_SEEN\""
            ))
            .env("HOME", &layout.home)
            .env("ZDOTDIR", &layout.home)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            format!(
                "--shell {} -b mi perfil",
                Path::new(program).file_name().unwrap().to_str().unwrap()
            ),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    // Another copy of Grant asks for a reinstall.
    let mut moved = layout.clone();
    moved.executable = PathBuf::from("/Applications/Grant.app/Contents/MacOS/grant");
    assert_eq!(install::status(&moved).state, State::Outdated);

    let status = install::uninstall(&layout).unwrap();
    assert_eq!(status.state, State::Missing);
    assert!(status.shells.is_empty());
    assert_eq!(
        fs::read_to_string(layout.home.join(".zshrc")).unwrap(),
        original
    );
    assert_eq!(
        fs::read_to_string(dotfiles.join("bashrc")).unwrap(),
        "alias ll='ls -l'\n"
    );
    assert!(!layout.root.exists());
    assert!(
        !layout
            .home
            .join(".config/fish/functions/grant.fish")
            .exists()
    );
}

#[test]
fn a_missing_zshrc_is_created_and_a_broken_block_is_reported() {
    let Home { layout, _directory } = home(false);
    let status = install::install(&layout).unwrap();
    assert_eq!(status.shells, [Shell::Zsh]);
    assert!(layout.home.join(".zshrc").is_file());
    assert!(!layout.config_home.join("fish").exists());

    assert_eq!(
        install::strip_block("a\n# >>> grant >>>\nx\n# <<< grant <<<\nb\n").unwrap(),
        "a\nb\n"
    );
    assert!(install::strip_block("a\n# >>> grant >>>\nx\n").is_err());
}

#[test]
fn zdotdir_set_in_zshenv_moves_the_block_and_uninstall_clears_the_old_one() {
    let Home {
        mut layout,
        _directory,
    } = home(false);
    let zdot = layout.home.join("zdot");
    let zshenv = layout.home.join(".zshenv");
    // Noise a tool prints from .zshenv must not hide the answer.
    fs::write(
        &zshenv,
        "echo hola\nprintf sin-salto\nexport ZDOTDIR=\"$HOME/zdot\"\n",
    )
    .unwrap();
    assert_eq!(install::zdotdir_from_zsh(&layout.home), Some(zdot.clone()));
    fs::write(&zshenv, "sleep 10\n").unwrap();
    let start = std::time::Instant::now();
    assert_eq!(install::zdotdir_from_zsh(&layout.home), None);
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
    fs::remove_file(&zshenv).unwrap();
    assert_eq!(install::zdotdir_from_zsh(&layout.home), None);

    // A block an older version left in ~/.zshrc.
    install::install(&layout).unwrap();
    layout.zdotdir = Some(zdot.clone());
    install::install(&layout).unwrap();
    assert!(
        fs::read_to_string(zdot.join(".zshrc"))
            .unwrap()
            .contains(install::START)
    );

    install::uninstall(&layout).unwrap();
    for rc in [zdot.join(".zshrc"), layout.home.join(".zshrc")] {
        assert!(!fs::read_to_string(rc).unwrap().contains(install::START));
    }
}
