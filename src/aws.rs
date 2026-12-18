//! AWS CLI operations, token discovery and shared PKCE login attempts.
use std::{
    collections::HashMap,
    env, fs,
    path::PathBuf,
    process::Command,
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

use jiff::Timestamp;
use serde::Deserialize;
use serde_json::Value;
use thiserror::Error;
use url::Url;

use crate::{
    access::{self, Origin},
    browser::{Browser, Launcher},
    catalog::{Access, Catalog, Connection, Paths, Profile},
    process::{Cancellation, run},
    publication::{self, Section},
};

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum Error {
    #[error("AWS CLI v2 no está disponible. Instálala y vuelve a comprobar en Ajustes.")]
    CliMissing,
    #[error("Actualiza AWS CLI a 2.22 o posterior para usar el acceso PKCE.")]
    PkceVersion,
    #[error("AWS CLI no pudo completar la operación.")]
    Cli,
    #[error("Elige un navegador instalado en Ajustes o en el perfil y vuelve a intentar.")]
    BrowserMissing,
    #[error("No se pudo abrir el navegador elegido. Comprueba su instalación.")]
    BrowserLaunch,
    #[error("Operación cancelada. Puedes volver a intentar.")]
    Cancelled,
    #[error("La operación superó el tiempo de espera. Vuelve a intentar.")]
    Timeout,
    #[error("Sin conexión con AWS. Comprueba la red o el proxy y vuelve a intentar.")]
    Network,
    #[error(
        "AWS denegó el acceso. Comprueba los permisos de la asignación y, para AssumeRole, la confianza del rol."
    )]
    Denied,
    #[error("Inicia sesión en Identity Center para continuar.")]
    Missing,
    #[error("La sesión de Identity Center venció. Vuelve a iniciar sesión.")]
    Expired,
    #[error("AWS rechazó el token SSO. Vuelve a iniciar sesión.")]
    Rejected,
    #[error(
        "Falta el perfil de origen «{0}». Restaura su sección en tu config de AWS o edita el acceso para elegir otro origen."
    )]
    SourceMissing(String),
    #[error(
        "El perfil de origen necesita credenciales. Autentícalo desde la terminal y vuelve a probar."
    )]
    SourceAuth,
    #[error(
        "El origen requiere un mecanismo interactivo que Grant no admite. Elige otro perfil de origen."
    )]
    InteractiveSource,
    #[error(
        "Falló el proveedor de credenciales del origen. Comprueba el proceso en la terminal y vuelve a probar."
    )]
    SourceProcess,
    #[error("La caché de AWS no corresponde a la conexión o está dañada.")]
    Cache,
    #[error(
        "AWS usa Credential Daemon para esta sesión y no comparte su token con Grant. Prueba el perfil o abre su consola."
    )]
    Daemon,
    #[error("AWS CLI devolvió una respuesta incompleta o incompatible.")]
    Response,
    #[error("AWS CLI no emitió una URL PKCE reconocida. Comprueba su versión.")]
    LoginUrl,
    #[error("La identidad de AWS no coincide con la cuenta y el rol guardados.")]
    Identity,
    #[error(
        "La consola necesita credenciales temporales. Usa un perfil de Identity Center o AssumeRole."
    )]
    LongTermKeys,
    #[error("{0}")]
    Config(String),
}

impl Error {
    pub fn requires_sso_login(&self) -> bool {
        matches!(self, Self::Missing | Self::Expired | Self::Rejected)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionStatus {
    Ready,
    Missing,
    Expired,
    Unavailable,
    Managed,
}

#[derive(Clone)]
pub struct Cli {
    executable: PathBuf,
    pub version: String,
}

impl Cli {
    pub fn detect(cancel: &Cancellation) -> Option<Self> {
        let candidates: Vec<PathBuf> = match env::var_os("GRANT_AWS_CLI") {
            Some(path) => vec![path.into()],
            None => env::var_os("PATH")
                .into_iter()
                .flat_map(|path| env::split_paths(&path).collect::<Vec<_>>())
                .map(|path| path.join("aws"))
                .chain(["/usr/local/bin/aws", "/opt/homebrew/bin/aws"].map(PathBuf::from))
                .collect(),
        };
        candidates
            .into_iter()
            .find_map(|path| Self::probe(path, cancel))
    }

    pub fn probe(path: PathBuf, cancel: &Cancellation) -> Option<Self> {
        let executable = path.canonicalize().ok()?;
        let mut command = Command::new(&executable);
        command.arg("--version");
        let result = run(command, None, Duration::from_secs(5), cancel, |_, _| Ok(())).ok()?;
        let version = [&result.stdout, &result.stderr]
            .into_iter()
            .find_map(|stream| {
                let text = std::str::from_utf8(stream).ok()?.trim();
                let version = text.split_whitespace().next()?;
                (version.starts_with("aws-cli/2.")
                    && version
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"./-+".contains(&b)))
                .then(|| version.to_string())
            })?;
        result.success.then_some(Self {
            executable,
            version,
        })
    }

    pub fn supports_pkce(&self) -> bool {
        self.version
            .split('.')
            .nth(1)
            .and_then(|minor| minor.parse::<u32>().ok())
            .is_some_and(|minor| minor >= 22)
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub account_id: String,
    #[serde(default)]
    pub account_name: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Role {
    pub account_id: String,
    pub role_name: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Identity {
    pub account: String,
    pub arn: String,
    #[serde(default)]
    pub user_id: String,
}

/// Temporary credentials for one console sign-in. Kept in memory only and
/// deliberately without Debug or Serialize so they cannot reach a log.
pub struct Credentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: String,
    /// When AWS CLI reports one, the RFC 3339 time the credentials expire.
    pub expiration: Option<String>,
}

/// What a terminal should use for a profile: its temporary credentials, or
/// only its name when AWS CLI resolves it from permanent keys that Grant
/// never copies into the environment.
pub enum Terminal {
    Temporary(Credentials),
    Profile,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Exported {
    access_key_id: String,
    secret_access_key: String,
    #[serde(default)]
    session_token: Option<String>,
    #[serde(default)]
    expiration: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Token {
    start_url: String,
    region: String,
    access_token: String,
    expires_at: String,
}

#[derive(Default)]
struct Flight {
    result: Mutex<Option<Result<(), Error>>>,
    done: Condvar,
}

type Flights = Arc<Mutex<HashMap<PathBuf, Arc<Flight>>>>;

#[derive(Clone)]
pub struct Aws {
    paths: Paths,
    cli: Cli,
    launcher: Launcher,
    flights: Flights,
}

#[derive(Clone, Copy)]
pub struct Login<'a> {
    pub browser: Option<Browser>,
    pub cancel: &'a Cancellation,
    pub waiting: &'a (dyn Fn() + Sync),
}

impl Aws {
    pub fn new(paths: Paths, cli: Cli, launcher: Launcher) -> Self {
        Self {
            paths,
            cli,
            launcher,
            flights: Flights::default(),
        }
    }

    pub fn accounts(
        &self,
        connection: &Connection,
        renewal_profile: Option<&Profile>,
        login: Login<'_>,
    ) -> Result<Vec<Account>, Error> {
        self.discover(connection, renewal_profile, None, "accountList", login)
    }

    pub fn roles(
        &self,
        connection: &Connection,
        renewal_profile: Option<&Profile>,
        account: &str,
        login: Login<'_>,
    ) -> Result<Vec<Role>, Error> {
        let roles: Vec<Role> = self.discover(
            connection,
            renewal_profile,
            Some(account),
            "roleList",
            login,
        )?;
        if roles
            .iter()
            .any(|role| role.account_id != account || !valid_role(&role.role_name))
        {
            return Err(Error::Response);
        }
        Ok(roles)
    }

    fn discover<T: serde::de::DeserializeOwned>(
        &self,
        connection: &Connection,
        renewal_profile: Option<&Profile>,
        account: Option<&str>,
        field: &str,
        login: Login<'_>,
    ) -> Result<Vec<T>, Error> {
        let operation = || {
            let token = token(&self.paths, connection)?;
            let mut args = vec!["sso"];
            if let Some(account) = account {
                if !valid_account(account) {
                    return Err(Error::Response);
                }
                args.extend(["list-account-roles", "--account-id", account]);
            } else {
                args.push("list-accounts");
            }
            args.extend([
                "--access-token",
                "file:///dev/stdin",
                "--region",
                &connection.region,
                "--output",
                "json",
            ]);
            let mut result = self.json(&args, Some(&token.access_token), login.cancel)?;
            if ["nextToken", "NextToken"]
                .into_iter()
                .any(|key| result.get(key).is_some_and(|token| !token.is_null()))
            {
                return Err(Error::Response);
            }
            let entries = result.get_mut(field).ok_or(Error::Response)?.take();
            serde_json::from_value(entries).map_err(|_| Error::Response)
        };
        match operation() {
            Err(Error::Expired) => {
                if let Some(profile) = renewal_profile {
                    match self.verify_once(connection, profile, login.cancel) {
                        Ok(_) => match operation() {
                            Err(error) if error.requires_sso_login() => {}
                            result => return result,
                        },
                        Err(error) if error.requires_sso_login() => {}
                        Err(error) => return Err(error),
                    }
                }
            }
            Err(error) if error.requires_sso_login() => {}
            result => return result,
        }
        self.login(connection, login)?;
        operation()
    }

    /// Proves a profile works the way **Renovar** does: asks AWS who it is
    /// and checks the answer matches the profile, signing in to Identity
    /// Center when the session its chain uses is missing or expired, and
    /// first in any case for an SSO profile with `force_login`. IAM web
    /// profiles have no CLI session to check.
    pub fn check(
        &self,
        catalog: &Catalog,
        profile: &Profile,
        force_login: bool,
        login: Login<'_>,
    ) -> Result<Identity, Error> {
        match profile.access {
            Access::Sso => {
                let connection = catalog
                    .connections
                    .iter()
                    .find(|item| item.id == profile.connection)
                    .ok_or_else(|| Error::Config("Falta la conexión de Identity Center.".into()))?;
                self.verify(connection, profile, force_login, login)
            }
            Access::Iam => Err(Error::Config(
                "Usa Abrir consola para acceder con IAM web.".into(),
            )),
            Access::Assume { .. } => self.verify_assume(catalog, profile, login),
            Access::Cli { .. } => self.verify_chain(catalog, profile, login),
        }
    }

    /// `sts get-caller-identity` for a profile as AWS CLI resolves it now.
    /// Never signs in: an expired session comes back as an error.
    pub fn identity(&self, profile: &Profile, cancel: &Cancellation) -> Result<Identity, Error> {
        self.caller_identity(&profile.cli_name, cancel)
    }

    pub fn verify(
        &self,
        connection: &Connection,
        profile: &Profile,
        force_login: bool,
        login: Login<'_>,
    ) -> Result<Identity, Error> {
        if !force_login {
            match self.verify_once(connection, profile, login.cancel) {
                Err(error) if error.requires_sso_login() => {}
                result => return result,
            }
        }
        let connection = self.profile_connection(connection, profile)?;
        self.login(&connection, login)?;
        self.verify_once(&connection, profile, login.cancel)
    }

    pub fn verify_assume(
        &self,
        catalog: &Catalog,
        profile: &Profile,
        login: Login<'_>,
    ) -> Result<Identity, Error> {
        let identity = self.verify_chain(catalog, profile, login)?;
        let prefix = format!(
            "arn:aws:sts::{}:assumed-role/{}/",
            profile.account_id, profile.role
        );
        if identity.account != profile.account_id
            || !identity
                .arn
                .strip_prefix(&prefix)
                .is_some_and(|session| !session.is_empty() && !session.contains('/'))
        {
            return Err(Error::Identity);
        }
        Ok(identity)
    }

    /// Asks AWS who a profile is, renewing the Identity Center session its
    /// source chain uses when it has one. Used as is for opaque CLI profiles.
    pub fn verify_chain(
        &self,
        catalog: &Catalog,
        profile: &Profile,
        login: Login<'_>,
    ) -> Result<Identity, Error> {
        let connection = self.assume_connection(catalog, profile)?;
        let identity = match self.caller_identity(&profile.cli_name, login.cancel) {
            Err(error) if error.requires_sso_login() => {
                let connection = connection.as_ref().ok_or(Error::SourceAuth)?;
                self.login(connection, login)?;
                if self.assume_connection(catalog, profile)?.as_ref() != Some(connection) {
                    return Err(Error::Config(
                        "El origen SSO cambió durante el login. Vuelve a probar el perfil.".into(),
                    ));
                }
                self.caller_identity(&profile.cli_name, login.cancel)?
            }
            result => result?,
        };
        Ok(identity)
    }

    fn assume_connection(
        &self,
        catalog: &Catalog,
        profile: &Profile,
    ) -> Result<Option<Connection>, Error> {
        let text = publication::config_text(&self.paths.config).map_err(Error::Config)?;
        match access::resolve_origin(
            &self.paths.config,
            &publication::config(&text),
            catalog,
            profile,
        )? {
            Origin::GrantSso(source) => {
                let connection = catalog
                    .connections
                    .iter()
                    .find(|connection| connection.id == source.connection)
                    .ok_or_else(|| Error::Config("Falta la conexión del origen SSO.".into()))?;
                self.profile_connection(connection, source).map(Some)
            }
            Origin::ExternalSso(session) => self.external_login_connection(&session).map(Some),
            Origin::Cli => Ok(None),
        }
    }

    pub fn assume_status(&self, catalog: &Catalog, profile: &Profile) -> Option<SessionStatus> {
        self.assume_connection(catalog, profile)
            .ok()
            .flatten()
            .map(|connection| session_status(&self.paths, &connection))
    }

    fn external_login_connection(&self, session: &str) -> Result<Connection, Error> {
        if !valid_name(session) {
            return Err(Error::Config(
                "El nombre de la sesión SSO externa no es válido.".into(),
            ));
        }
        let config =
            publication::read_values(&self.paths.config, &format!("sso-session {session}"))
                .map_err(Error::Config)?;
        let Some(start_url) = config
            .get("sso_start_url")
            .filter(|url| valid_start_url(url))
        else {
            return Err(Error::Config(
                "La sesión SSO externa necesita una URL de inicio válida.".into(),
            ));
        };
        let Some(region) = config
            .get("sso_region")
            .filter(|region| valid_region(region))
        else {
            return Err(Error::Config(
                "La sesión SSO externa necesita una región de AWS comercial válida.".into(),
            ));
        };
        Ok(Connection {
            session: session.into(),
            start_url: start_url.clone(),
            region: region.clone(),
            id: String::new(),
            name: String::new(),
            extra: Vec::new(),
        })
    }

    /// Resolves a profile's temporary credentials through AWS CLI, renewing the
    /// Identity Center session its chain uses when it expired.
    pub fn console_credentials(
        &self,
        catalog: &Catalog,
        profile: &Profile,
        login: Login<'_>,
    ) -> Result<Credentials, Error> {
        self.renewing(catalog, profile, login, || {
            self.export_credentials(&profile.cli_name, login.cancel)
        })
    }

    /// Like `console_credentials`, but a profile backed by permanent keys is
    /// handed to the terminal by name instead of being rejected.
    pub fn terminal_credentials(
        &self,
        catalog: &Catalog,
        profile: &Profile,
        login: Login<'_>,
    ) -> Result<Terminal, Error> {
        self.renewing(catalog, profile, login, || {
            match self.export_credentials(&profile.cli_name, login.cancel) {
                Ok(credentials) => Ok(Terminal::Temporary(credentials)),
                Err(Error::LongTermKeys) => Ok(Terminal::Profile),
                Err(error) => Err(error),
            }
        })
    }

    /// Runs `operation`; when it needs an Identity Center login, signs in with
    /// the session the profile's chain uses and runs it once more.
    fn renewing<T>(
        &self,
        catalog: &Catalog,
        profile: &Profile,
        login: Login<'_>,
        operation: impl Fn() -> Result<T, Error>,
    ) -> Result<T, Error> {
        match operation() {
            Err(error) if error.requires_sso_login() => {}
            result => return result,
        }
        let connection = match &profile.access {
            Access::Sso => {
                let connection = catalog
                    .connections
                    .iter()
                    .find(|item| item.id == profile.connection)
                    .ok_or_else(|| Error::Config("Falta la conexión de Identity Center.".into()))?;
                self.profile_connection(connection, profile)?
            }
            Access::Iam => return Err(Error::SourceAuth),
            Access::Assume { .. } | Access::Cli { .. } => self
                .assume_connection(catalog, profile)?
                .ok_or(Error::SourceAuth)?,
        };
        self.login(&connection, login)?;
        operation()
    }

    fn export_credentials(&self, name: &str, cancel: &Cancellation) -> Result<Credentials, Error> {
        let result = self.json(
            &[
                "configure",
                "export-credentials",
                "--profile",
                name,
                "--format",
                "process",
            ],
            None,
            cancel,
        )?;
        let exported: Exported = serde_json::from_value(result).map_err(|_| Error::Response)?;
        let session_token = exported
            .session_token
            .filter(|token| !token.trim().is_empty())
            .ok_or(Error::LongTermKeys)?;
        if exported.access_key_id.trim().is_empty() || exported.secret_access_key.trim().is_empty()
        {
            return Err(Error::Response);
        }
        Ok(Credentials {
            access_key_id: exported.access_key_id,
            secret_access_key: exported.secret_access_key,
            session_token,
            expiration: exported
                .expiration
                .filter(|time| time.parse::<Timestamp>().is_ok()),
        })
    }

    fn caller_identity(&self, name: &str, cancel: &Cancellation) -> Result<Identity, Error> {
        let result = self.json(
            &[
                "sts",
                "get-caller-identity",
                "--profile",
                name,
                "--output",
                "json",
            ],
            None,
            cancel,
        )?;
        serde_json::from_value(result).map_err(|_| Error::Response)
    }

    fn verify_once(
        &self,
        connection: &Connection,
        profile: &Profile,
        cancel: &Cancellation,
    ) -> Result<Identity, Error> {
        self.profile_connection(connection, profile)?;
        let identity = self.caller_identity(&profile.cli_name, cancel)?;
        let prefix = format!(
            "arn:aws:sts::{}:assumed-role/AWSReservedSSO_{}_",
            profile.account_id, profile.role
        );
        let matches_role = identity
            .arn
            .strip_prefix(&prefix)
            .and_then(|arn| arn.split_once('/'))
            .is_some_and(|(suffix, session)| {
                !suffix.is_empty()
                    && suffix.bytes().all(|b| b.is_ascii_hexdigit())
                    && !session.is_empty()
                    && !session.contains('/')
            });
        if identity.account != profile.account_id || !matches_role {
            return Err(Error::Identity);
        }
        Ok(identity)
    }

    fn profile_connection(
        &self,
        connection: &Connection,
        profile: &Profile,
    ) -> Result<Connection, Error> {
        if profile.external_session.is_some() {
            return Err(Error::Config(
                "Este perfil aún no es de Grant. Vuelve a leer tu config de AWS desde Ajustes."
                    .into(),
            ));
        }
        publication::ensure_owned(&self.paths.config, &Section::profile(profile, connection))
            .map_err(Error::Config)?;
        publication::ensure_owned(&self.paths.config, &Section::session(connection))
            .map_err(Error::Config)?;
        Ok(connection.clone())
    }

    pub fn login(&self, connection: &Connection, login: Login<'_>) -> Result<(), Error> {
        login.cancel.check()?;
        let key = cache_path(&self.paths, connection);
        let (flight, leader) = {
            let mut flights = self.flights.lock().map_err(|_| Error::Cli)?;
            if let Some(flight) = flights.get(&key) {
                (flight.clone(), false)
            } else {
                let flight = Arc::new(Flight::default());
                flights.insert(key.clone(), flight.clone());
                (flight, true)
            }
        };
        if !leader {
            (login.waiting)();
            let mut result = flight.result.lock().map_err(|_| Error::Cli)?;
            loop {
                login.cancel.check()?;
                if let Some(result) = &*result {
                    return result.clone();
                }
                (result, _) = flight
                    .done
                    .wait_timeout(result, Duration::from_millis(40))
                    .map_err(|_| Error::Cli)?;
            }
        }
        let result = self.login_once(connection, login);
        *flight.result.lock().map_err(|_| Error::Cli)? = Some(result.clone());
        flight.done.notify_all();
        self.flights.lock().map_err(|_| Error::Cli)?.remove(&key);
        result
    }

    fn login_once(&self, connection: &Connection, login: Login<'_>) -> Result<(), Error> {
        let browser = login.browser.ok_or(Error::BrowserMissing)?;
        if !self.cli.supports_pkce() {
            return Err(Error::PkceVersion);
        }
        let values = checked_session(&self.paths, connection)?;
        // The CLI can rewrite sso_region during login. Keep that write outside the
        // published config and let the CLI use its real HOME and session cache.
        let mut scoped = tempfile::NamedTempFile::new().map_err(|_| Error::Cli)?;
        {
            use std::io::Write;
            writeln!(scoped, "[sso-session {}]", connection.session).map_err(|_| Error::Cli)?;
            for key in [
                "sso_start_url",
                "sso_region",
                "sso_registration_scopes",
                "credential_storage",
                "credential_daemon",
            ] {
                if let Some(value) = values.get(key) {
                    writeln!(scoped, "{key} = {value}").map_err(|_| Error::Cli)?;
                }
            }
        }
        let mut command = self.command(&[
            "sso",
            "login",
            "--sso-session",
            &connection.session,
            "--no-browser",
        ]);
        command.env("AWS_CONFIG_FILE", scoped.path());
        (login.waiting)();
        let mut opened = false;
        let result = run(
            command,
            None,
            Duration::from_secs(180),
            login.cancel,
            |line, cancel| {
                if !opened && pkce_url(line) {
                    self.launcher.open(browser, line.trim(), cancel)?;
                    opened = true;
                }
                Ok(())
            },
        )?;
        if !result.success {
            return Err(classify(&result.stderr));
        }
        if !opened {
            return Err(Error::LoginUrl);
        }
        let resolved = publication::read_values(
            scoped.path(),
            &format!("sso-session {}", connection.session),
        )
        .map_err(Error::Config)?;
        if let Some(region) = resolved.get("sso_region")
            && region != &connection.region
        {
            return Err(Error::Config(format!(
                "AWS resolvió la región {region}. Actualiza la conexión con esa región."
            )));
        }
        Ok(())
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.cli.executable);
        command
            .args(args)
            .args(["--no-cli-pager", "--no-cli-auto-prompt"])
            .env("HOME", &self.paths.home)
            .env("AWS_CONFIG_FILE", &self.paths.config)
            .env("AWS_EC2_METADATA_DISABLED", "true")
            .env("AWS_IGNORE_CONFIGURED_ENDPOINT_URLS", "true")
            .env("AWS_CLI_HISTORY_FILE", "/dev/null")
            .env("PYTHONUNBUFFERED", "1");
        for name in [
            "AWS_PROFILE",
            "AWS_DEFAULT_PROFILE",
            "AWS_ACCESS_KEY_ID",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_SESSION_TOKEN",
            "AWS_SECURITY_TOKEN",
            "AWS_WEB_IDENTITY_TOKEN_FILE",
            "AWS_ROLE_ARN",
            "AWS_DEFAULT_REGION",
            "AWS_REGION",
        ] {
            command.env_remove(name);
        }
        command
    }

    fn json(
        &self,
        args: &[&str],
        input: Option<&str>,
        cancel: &Cancellation,
    ) -> Result<Value, Error> {
        let mut command = self.command(args);
        // The calls with an explicit token need only their command-line region.
        // An empty config keeps CLI history disabled for these calls.
        let isolated = input
            .map(|_| tempfile::NamedTempFile::new())
            .transpose()
            .map_err(|_| Error::Cli)?;
        if let Some(config) = &isolated {
            command.env("AWS_CONFIG_FILE", config.path());
        }
        let result = run(command, input, Duration::from_secs(60), cancel, |_, _| {
            Ok(())
        })?;
        if !result.success {
            return Err(classify(&result.stderr));
        }
        serde_json::from_slice(&result.stdout).map_err(|_| Error::Response)
    }
}

pub fn session_status(paths: &Paths, connection: &Connection) -> SessionStatus {
    match token(paths, connection) {
        Ok(_) => SessionStatus::Ready,
        Err(Error::Missing) => SessionStatus::Missing,
        Err(Error::Expired) => SessionStatus::Expired,
        Err(Error::Daemon) => SessionStatus::Managed,
        Err(_) => SessionStatus::Unavailable,
    }
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

pub fn valid_role(role: &str) -> bool {
    !role.is_empty()
        && role.len() <= 64
        && role
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_+=,.@-".contains(&b))
}

pub fn valid_account(account: &str) -> bool {
    account.len() == 12 && account.bytes().all(|b| b.is_ascii_digit())
}

pub fn valid_region(region: &str) -> bool {
    let mut parts = region.split('-');
    let valid = !region.starts_with("cn-")
        && !region.starts_with("us-gov-")
        && region.len() <= 32
        && parts.clone().count() >= 3
        && parts.all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        });
    valid && region.as_bytes().last().is_some_and(u8::is_ascii_digit)
}

pub fn valid_start_url(text: &str) -> bool {
    !text.contains(char::is_whitespace)
        && Url::parse(text).is_ok_and(|url| {
            url.scheme() == "https"
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
                && url.query().is_none()
        })
}

fn checked_session(
    paths: &Paths,
    connection: &Connection,
) -> Result<HashMap<String, String>, Error> {
    if !valid_name(&connection.session) {
        return Err(Error::Cache);
    }
    let values = publication::read_values(
        &paths.config,
        &format!("sso-session {}", connection.session),
    )
    .map_err(Error::Config)?;
    if values.get("sso_start_url") != Some(&connection.start_url)
        || values.get("sso_region") != Some(&connection.region)
    {
        return Err(Error::Config(
            "La sesión de AWS no coincide con la conexión guardada.".into(),
        ));
    }
    Ok(values)
}

fn cache_path(paths: &Paths, connection: &Connection) -> PathBuf {
    let hash = sha1_smol::Sha1::from(connection.session.as_bytes()).digest();
    paths
        .home
        .join(".aws/sso/cache")
        .join(format!("{hash}.json"))
}

fn token(paths: &Paths, connection: &Connection) -> Result<Token, Error> {
    let values = checked_session(paths, connection)?;
    if protected_storage(&values) {
        return Err(Error::Daemon);
    }
    let data = fs::read(cache_path(paths, connection)).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            Error::Missing
        } else {
            Error::Cache
        }
    })?;
    let token: Token = serde_json::from_slice(&data).map_err(|_| Error::Cache)?;
    if token.start_url != connection.start_url
        || token.region != connection.region
        || token.access_token.trim().is_empty()
    {
        return Err(Error::Cache);
    }
    let expiration = token
        .expires_at
        .parse::<Timestamp>()
        .map_err(|_| Error::Cache)?;
    if expiration <= Timestamp::now() {
        return Err(Error::Expired);
    }
    Ok(token)
}

fn protected_storage(values: &HashMap<String, String>) -> bool {
    values.contains_key("credential_daemon")
        || env::var("AWS_CREDENTIAL_STORAGE")
            .ok()
            .or_else(|| values.get("credential_storage").cloned())
            .is_some_and(|mode| mode != "file")
}

fn pkce_url(line: &str) -> bool {
    let line = line.trim();
    if line.contains(char::is_whitespace) {
        return false;
    }
    Url::parse(line).is_ok_and(|url| {
        let oidc_host = url
            .host_str()
            .and_then(|host| {
                host.strip_suffix(".amazonaws.com")
                    .or_else(|| host.strip_suffix(".api.aws"))
            })
            .and_then(|host| {
                host.strip_prefix("oidc.")
                    .or_else(|| host.strip_prefix("oidc-fips."))
            })
            .is_some_and(valid_region);
        let mut params = url.query_pairs();
        let exactly = |key, value: &str| {
            let mut matches = url.query_pairs().filter(|(name, _)| name == key);
            matches.next().is_some_and(|(_, actual)| actual == value) && matches.next().is_none()
        };
        url.scheme() == "https"
            && oidc_host
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/authorize"
            && url.fragment().is_none()
            && exactly("response_type", "code")
            && exactly("code_challenge_method", "S256")
            && params.any(|(key, value)| key == "state" && !value.is_empty())
            && url
                .query_pairs()
                .any(|(key, value)| key == "code_challenge" && !value.is_empty())
    })
}

fn classify(stderr: &[u8]) -> Error {
    let text = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    let has = |patterns: &[&str]| patterns.iter().any(|pattern| text.contains(pattern));
    if has(&["(accessdenied", "(forbidden", "(unauthorizedoperation"]) {
        Error::Denied
    } else if has(&["(unauthorizedexception)", "(invalidgrantexception)"]) {
        Error::Rejected
    } else if has(&["(expiredtoken", "error loading sso token", "refresh failed"])
        || text.contains("sso session") && text.contains("expired")
    {
        Error::Expired
    } else if has(&[
        "error when retrieving credentials from custom-process",
        "credential_process",
    ]) {
        Error::SourceProcess
    } else if has(&["mfa token", "mfa code", "cannot prompt for mfa"]) {
        Error::InteractiveSource
    } else if has(&[
        "(invalidclienttokenid",
        "unable to locate credentials",
        "partial credentials",
    ]) {
        Error::SourceAuth
    } else if has(&[
        "could not connect to the endpoint",
        "failed to connect to proxy",
        "read timeout",
        "connect timeout",
        "connection was closed",
        "ssl validation failed",
        "failed to resolve start url:",
    ]) && !text.contains("failed to resolve start url: http ")
    {
        Error::Network
    } else if has(&[
        "pendingauthorizationexpired",
        "authorizationpendingexception",
        "authorization timed out",
    ]) {
        Error::Timeout
    } else {
        Error::Cli
    }
}
