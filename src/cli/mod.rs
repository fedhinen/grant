//! `grant` in the terminal: temporary credentials for the current shell or the
//! profile's console, with the same session renewal the window uses.
//!
//! The installed shell function evaluates stdout, so only the export script
//! goes there. Everything meant for the person goes to stderr.
pub mod install;
pub(crate) mod picker;
mod shell;
#[cfg(test)]
mod tests;

use std::{
    ffi::OsString,
    io::{self, IsTerminal, Write},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

use jiff::{Timestamp, tz::TimeZone};

pub use shell::Shell;

use crate::{
    aws::{self, Aws, Cli, Login, Terminal},
    browser::Launcher,
    catalog::{Access, Catalog, Paths, Profile},
    console::{self, Opened},
    process::Cancellation,
    publication,
};

const USAGE: &str = "\
Uso:
  grant [perfil]       Carga en esta terminal las credenciales temporales del perfil
  grant -b [perfil]    Abre la consola del perfil en Firefox

Sin perfil, muestra la lista de perfiles por organización.
El perfil es su nombre CLI o su nombre en Grant.
Si la sesión venció, Grant inicia sesión con el navegador configurado y continúa.";

const UNSORTED: &str = "Sin organizar";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Env,
    Browser,
}

#[derive(Debug, PartialEq, Eq)]
struct Options {
    mode: Mode,
    shell: Option<Shell>,
    name: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Run(Options),
    Help,
    Version,
}

#[derive(Debug, PartialEq, Eq)]
enum Failure {
    Cancelled,
    Message(String),
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Self::Message(message.into())
    }
}

fn parse(args: &[String]) -> Result<Command, String> {
    let mut options = Options {
        mode: Mode::Env,
        shell: None,
        name: None,
    };
    let mut words = Vec::new();
    let mut args = args.iter();
    let mut literal = false;
    while let Some(arg) = args.next() {
        if literal || !arg.starts_with('-') || arg == "-" {
            words.push(arg.as_str());
            continue;
        }
        match arg.as_str() {
            "--" => literal = true,
            "-b" | "--browser" => options.mode = Mode::Browser,
            "-h" | "--help" => return Ok(Command::Help),
            "-V" | "--version" => return Ok(Command::Version),
            "--shell" => {
                let name = args.next().ok_or("Falta el nombre del shell.")?;
                options.shell = Some(Shell::parse(name).ok_or("Shell no compatible.")?);
            }
            other => match other.strip_prefix("--shell=") {
                Some(name) => {
                    options.shell = Some(Shell::parse(name).ok_or("Shell no compatible.")?)
                }
                None => return Err(format!("Opción desconocida «{other}».")),
            },
        }
    }
    // Names in Grant can have spaces: `grant Producción lectura` works unquoted.
    options.name = (!words.is_empty()).then(|| words.join(" "));
    Ok(Command::Run(options))
}

/// What `run` needs from the machine, so tests can supply doubles.
struct Tools {
    paths: Paths,
    aws: Option<Aws>,
    launcher: Launcher,
}

type Picker<'a> = dyn FnMut(&[picker::Entry], &str) -> Result<Option<String>, String> + 'a;

/// Entry point for `grant --cli …`. Returns the process exit code.
pub fn main(args: Vec<OsString>) -> i32 {
    let mut stderr = io::stderr();
    let args: Option<Vec<String>> = args.into_iter().map(|arg| arg.into_string().ok()).collect();
    let command = match args.ok_or_else(|| "Los argumentos no son UTF-8.".to_string()) {
        Ok(args) => parse(&args),
        Err(error) => Err(error),
    };
    let options = match command {
        Ok(Command::Run(options)) => options,
        Ok(Command::Help) => {
            let _ = writeln!(stderr, "{USAGE}");
            return 0;
        }
        Ok(Command::Version) => {
            let _ = writeln!(stderr, "grant {}", env!("CARGO_PKG_VERSION"));
            return 0;
        }
        Err(error) => {
            let _ = writeln!(stderr, "grant: {error}\n\n{USAGE}");
            return 2;
        }
    };
    let mut options = options;
    if options.mode == Mode::Env && options.shell.is_none() && io::stdout().is_terminal() {
        let _ = writeln!(
            stderr,
            "grant: la función de shell no está cargada, así que esta terminal no recibirá las variables. Instala la CLI desde Ajustes de Grant y abre una terminal nueva."
        );
        return 1;
    }
    if options.shell.is_none() {
        options.shell = std::env::var("SHELL")
            .ok()
            .and_then(|path| Shell::parse(path.rsplit('/').next().unwrap_or_default()));
    }
    let cancel = Cancellation::default();
    interrupt_cancels(&cancel);
    let tools = match Paths::resolve() {
        Ok(paths) => Tools {
            aws: Cli::detect(&cancel).map(|cli| Aws::new(paths.clone(), cli, Launcher::from_env())),
            paths,
            launcher: Launcher::from_env(),
        },
        Err(error) => {
            let _ = writeln!(stderr, "grant: {error}");
            return 1;
        }
    };
    let mut stdout = io::stdout().lock();
    let result = run(
        &options,
        &tools,
        &cancel,
        &mut stdout,
        &mut stderr,
        &mut picker::pick,
    );
    let _ = stdout.flush();
    match result {
        Ok(()) => 0,
        Err(Failure::Cancelled) => {
            let _ = writeln!(stderr, "grant: cancelado.");
            130
        }
        Err(Failure::Message(message)) => {
            let _ = writeln!(stderr, "grant: {message}");
            1
        }
    }
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_interrupt(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::Release);
}

/// Ctrl-C cancels the running step: the AWS CLI child is killed and the
/// browser is left alone, like Cancelar in the window.
fn interrupt_cancels(cancel: &Cancellation) {
    // SAFETY: the handler only stores into an atomic, which is signal safe.
    unsafe {
        libc::signal(
            libc::SIGINT,
            on_interrupt as extern "C" fn(libc::c_int) as libc::sighandler_t,
        );
    }
    let cancel = cancel.clone();
    thread::spawn(move || {
        while !INTERRUPTED.load(Ordering::Acquire) {
            thread::sleep(Duration::from_millis(50));
        }
        cancel.cancel();
    });
}

fn run(
    options: &Options,
    tools: &Tools,
    cancel: &Cancellation,
    out: &mut dyn Write,
    err: &mut dyn Write,
    pick: &mut Picker<'_>,
) -> Result<(), Failure> {
    let catalog = load_catalog(&tools.paths)?;
    let profile = choose(&catalog, options, pick)?;
    let browser = profile.browser.or(catalog.browser);
    let waiting = move || {
        let name = browser.map_or("el navegador", |browser| browser.name());
        eprintln!("Iniciando sesión en {name}… Completa el acceso allí. Ctrl-C cancela.");
    };
    let cancelled = |failure: Failure| {
        if cancel.check().is_err() {
            Failure::Cancelled
        } else {
            failure
        }
    };
    match options.mode {
        Mode::Browser => {
            let opened = console::open_profile(
                &tools.paths,
                tools.aws.as_ref(),
                &profile.id,
                browser,
                &tools.launcher,
                cancel,
                None,
                &waiting,
            )
            .map_err(|error| cancelled(error.into()))?;
            let _ = writeln!(
                err,
                "{}",
                match opened {
                    Opened::Container =>
                        format!("Firefox abrió «{}» en su contenedor.", profile.alias),
                    Opened::Browser =>
                        format!("Firefox abrió «{}» en una pestaña normal.", profile.alias),
                }
            );
            Ok(())
        }
        Mode::Env => {
            let aws = tools
                .aws
                .as_ref()
                .ok_or_else(|| aws::Error::CliMissing.to_string())?;
            let login = Login {
                browser,
                cancel,
                waiting: &waiting,
            };
            let terminal = aws
                .terminal_credentials(&catalog, profile, login)
                .map_err(|error| cancelled(error.to_string().into()))?;
            let shell = options.shell.unwrap_or(Shell::Zsh);
            let (script, summary) = exports(shell, profile, &terminal)?;
            out.write_all(script.as_bytes())
                .and_then(|()| out.flush())
                .map_err(|_| "No se pudo entregar las variables a la terminal.")?;
            let _ = writeln!(err, "{summary}");
            Ok(())
        }
    }
}

/// The catalog as the terminal and the MCP server may use it: never while a
/// change to the AWS config is half done or before onboarding finished.
pub(crate) fn load_catalog(paths: &Paths) -> Result<Catalog, String> {
    if publication::pending(paths)? {
        return Err(
            "Hay cambios del config de AWS sin terminar. Abre Grant para completarlos.".into(),
        );
    }
    let catalog = paths.load()?;
    if !catalog.onboarded {
        return Err("Abre Grant para completar la configuración inicial.".into());
    }
    Ok(catalog)
}

/// The script for `shell` and the line that tells the person what changed.
fn exports(
    shell: Shell,
    profile: &Profile,
    terminal: &Terminal,
) -> Result<(String, String), String> {
    let region = Some(profile.region.as_str()).filter(|region| aws::valid_region(region));
    let mut values = Vec::new();
    let expiration = match terminal {
        Terminal::Temporary(credentials) => {
            values.extend([
                ("AWS_ACCESS_KEY_ID", credentials.access_key_id.as_str()),
                (
                    "AWS_SECRET_ACCESS_KEY",
                    credentials.secret_access_key.as_str(),
                ),
                ("AWS_SESSION_TOKEN", credentials.session_token.as_str()),
            ]);
            if let Some(time) = &credentials.expiration {
                values.push(("AWS_CREDENTIAL_EXPIRATION", time.as_str()));
            }
            credentials.expiration.as_deref().and_then(local_time)
        }
        Terminal::Profile => None,
    };
    values.push(("AWS_PROFILE", profile.cli_name.as_str()));
    if let Some(region) = region {
        values.extend([("AWS_REGION", region), ("AWS_DEFAULT_REGION", region)]);
    }
    let script = shell::script(shell, &values)?;
    let mut summary = format!(
        "«{}» activo en esta terminal como {}",
        profile.alias, profile.cli_name
    );
    if let Some(region) = region {
        summary.push_str(&format!(" · {region}"));
    }
    summary.push_str(&match (terminal, expiration) {
        (Terminal::Profile, _) => {
            ". Usa claves permanentes: AWS CLI las lee del perfil y Grant no las copia al entorno."
                .to_string()
        }
        (_, Some(time)) => format!(" · vence a las {time}."),
        (_, None) => ".".to_string(),
    });
    Ok((script, summary))
}

fn local_time(text: &str) -> Option<String> {
    let time: Timestamp = text.parse().ok()?;
    Some(
        time.to_zoned(TimeZone::system())
            .strftime("%H:%M")
            .to_string(),
    )
}

/// Finds the profile the person named, or lets them pick one.
fn choose<'a>(
    catalog: &'a Catalog,
    options: &Options,
    pick: &mut Picker<'_>,
) -> Result<&'a Profile, Failure> {
    let usable = |profile: &&Profile| {
        options.mode == Mode::Browser || !matches!(profile.access, Access::Iam)
    };
    let pool: Vec<&Profile> = match options.name.as_deref().map(str::trim) {
        None | Some("") => catalog.profiles.iter().filter(usable).collect(),
        Some(name) => {
            let found = resolve(catalog, name);
            match found.as_slice() {
                [] => return Err(not_found(catalog, name, options.mode).into()),
                [profile] if !usable(profile) => {
                    return Err(format!(
                        "«{}» es un acceso IAM web: no tiene credenciales para la terminal. Abre su consola con «grant -b {}».",
                        profile.alias, name
                    )
                    .into());
                }
                [profile] => return Ok(profile),
                _ => found,
            }
        }
    };
    if pool.is_empty() {
        return Err(match options.mode {
            Mode::Env => "No hay perfiles con credenciales para la terminal. Crea uno en Grant.",
            Mode::Browser => "No hay perfiles. Crea uno en Grant.",
        }
        .into());
    }
    let entries = entries(catalog, &pool);
    let prompt = match options.mode {
        Mode::Env => "Perfil para esta terminal",
        Mode::Browser => "Perfil para abrir la consola",
    };
    let id = pick(&entries, prompt)?.ok_or(Failure::Cancelled)?;
    catalog
        .profile(&id)
        .ok_or_else(|| "El perfil ya no existe en Grant.".into())
}

/// Exact CLI name first; otherwise every profile whose name in Grant matches
/// regardless of case.
pub(crate) fn resolve<'a>(catalog: &'a Catalog, name: &str) -> Vec<&'a Profile> {
    if let Some(profile) = catalog
        .profiles
        .iter()
        .find(|profile| profile.cli_name() == Some(name))
    {
        return vec![profile];
    }
    let name = name.to_lowercase();
    catalog
        .profiles
        .iter()
        .filter(|profile| profile.alias.trim().to_lowercase() == name)
        .collect()
}

/// Up to five names of profiles that resemble `name`.
fn similar(catalog: &Catalog, name: &str, mode: Mode) -> Vec<String> {
    let profiles: Vec<&Profile> = catalog
        .profiles
        .iter()
        .filter(|profile| mode == Mode::Browser || !matches!(profile.access, Access::Iam))
        .collect();
    let entries = entries(catalog, &profiles);
    picker::filter(&entries, name)
        .into_iter()
        .take(5)
        .filter_map(|index| catalog.profile(&entries[index].id))
        .map(|profile| profile.cli_name().unwrap_or(&profile.alias).to_string())
        .collect()
}

fn not_found(catalog: &Catalog, name: &str, mode: Mode) -> String {
    let suggestions = similar(catalog, name, mode);
    let flag = if mode == Mode::Browser { " -b" } else { "" };
    if suggestions.is_empty() {
        format!("No hay un perfil «{name}». Escribe «grant{flag}» para ver la lista.")
    } else {
        format!(
            "No hay un perfil «{name}». Parecidos: {}.",
            suggestions.join(", ")
        )
    }
}

/// Finds the one profile `name` designates, for callers that cannot show the
/// picker: an unknown or ambiguous name is an error that names candidates.
pub(crate) fn find<'a>(catalog: &'a Catalog, name: &str) -> Result<&'a Profile, String> {
    let name = name.trim();
    match resolve(catalog, name).as_slice() {
        [profile] => Ok(profile),
        [] => {
            let suggestions = similar(catalog, name, Mode::Browser);
            Err(if suggestions.is_empty() {
                format!("No hay un perfil «{name}». Usa list_profiles para ver los nombres.")
            } else {
                format!(
                    "No hay un perfil «{name}». Parecidos: {}.",
                    suggestions.join(", ")
                )
            })
        }
        several => {
            let names: Vec<String> = several
                .iter()
                .map(|profile| {
                    let group = catalog
                        .organization_for(profile)
                        .and_then(|id| catalog.organization(id))
                        .map_or(UNSORTED, |org| org.name.as_str());
                    match profile.cli_name() {
                        Some(cli) => format!("{cli} ({group})"),
                        None => format!("«{}» ({group})", profile.alias),
                    }
                })
                .collect();
            Err(format!(
                "Hay {} perfiles llamados «{name}». Usa su nombre CLI: {}.",
                several.len(),
                names.join(", ")
            ))
        }
    }
}

/// Picker entries grouped by organization in the sidebar's order, with
/// "Sin organizar" last, and by name inside each group.
pub(crate) fn entries(catalog: &Catalog, profiles: &[&Profile]) -> Vec<picker::Entry> {
    let rank = |profile: &Profile| {
        catalog
            .organization_for(profile)
            .and_then(|id| catalog.organizations.iter().position(|org| org.id == id))
            .unwrap_or(usize::MAX)
    };
    let mut sorted = profiles.to_vec();
    sorted.sort_by_cached_key(|profile| (rank(profile), profile.alias.to_lowercase()));
    sorted
        .into_iter()
        .map(|profile| {
            let group = catalog
                .organization_for(profile)
                .and_then(|id| catalog.organization(id))
                .map_or(UNSORTED.to_string(), |org| org.name.clone());
            let detail: Vec<&str> = [profile.account_id.as_str(), profile.role.as_str()]
                .into_iter()
                .filter(|text| !text.is_empty())
                .collect();
            picker::Entry {
                id: profile.id.clone(),
                group,
                title: profile.alias.clone(),
                detail: detail.join(" · "),
                // Typing the CLI name still finds the profile without showing it.
                keywords: profile.cli_name().unwrap_or_default().to_owned(),
            }
        })
        .collect()
}
