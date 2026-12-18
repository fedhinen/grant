//! Grant's private rendezvous with the Firefox Native Messaging host.
use std::{
    env,
    fs::{self, DirBuilder},
    io::{self, Read, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use url::{Url, form_urlencoded};

use crate::{
    access, aws,
    browser::{Browser, Launcher},
    catalog::{self, Access, Catalog, Paths, Profile},
    federation,
    process::Cancellation,
};

const VERSION: u32 = 1;
const MAX_FRAME: usize = 16 * 1024;
const WAIT: Duration = Duration::from_secs(40);
const DELIVER: Duration = Duration::from_secs(8);
const SOCKET: &str = "open.sock";
const LINK: &str = "Library/Application Support/Grant/Firefox/linked-profile.json";
const MANIFEST: &str =
    "Library/Application Support/Mozilla/NativeMessagingHosts/local.grant.containers.json";
const SETUP: &str = "Firefox no respondió. Abre una ventana normal en Firefox 140 o posterior y revisa el panel Grant Containers para comprobar el host local y vincular el perfil.";
const CHANNEL: &str = "No se pudo usar el canal local de Grant. Comprueba la instalación del host y vuelve a intentar.";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Delivery {
    v: u32,
    id: String,
    access_id: String,
    alias: String,
    kind: Kind,
    url: String,
    expires_at_ms: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Iam,
    Sso,
    Federated,
}

impl Kind {
    fn valid_url(&self, url: &str) -> bool {
        match self {
            Self::Iam => valid_iam(url),
            Self::Sso => valid_sso(url),
            Self::Federated => federation::valid_federated(url),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Opened {
    Container,
    Browser,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    v: u32,
    id: String,
    access_id: String,
    outcome: Outcome,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Opened,
    ContainersUnavailable,
    InvalidDestination,
    OpenFailed,
    Expired,
}

impl Outcome {
    fn result(self) -> Result<(), String> {
        match self {
            Self::Opened => Ok(()),
            Self::ContainersUnavailable => Err("Habilita las pestañas contenedoras en el perfil de Firefox vinculado y vuelve a intentar.".into()),
            Self::InvalidDestination => Err("La extensión rechazó el destino. Comprueba que Grant y Grant Containers sean compatibles.".into()),
            Self::OpenFailed => Err("Firefox no pudo abrir la pestaña en su contenedor. Comprueba el perfil vinculado y vuelve a intentar.".into()),
            Self::Expired => Err("Venció la solicitud de apertura. Vuelve a intentar desde Grant.".into()),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    v: u32,
    id: String,
    body: Operation,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Operation {
    Ping {
        receiver: String,
    },
    Link {
        receiver: String,
    },
    /// Links the receiver only when no Firefox profile is linked yet.
    Claim {
        receiver: String,
    },
    Poll {
        receiver: String,
    },
    Complete {
        receipt: Receipt,
    },
}

#[derive(Serialize)]
struct Response {
    v: u32,
    id: Option<String>,
    body: Reply,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Reply {
    Ready { linked: bool },
    Idle,
    Deliver { delivery: Delivery },
    Accepted,
    Error { code: &'static str },
}

fn home() -> io::Result<PathBuf> {
    env::var_os("HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .ok_or(io::ErrorKind::NotFound.into())
}

fn runtime_dir(home: &Path) -> io::Result<PathBuf> {
    // This location must agree across processes launched by Grant and Firefox.
    // SAFETY: geteuid takes no pointers or preconditions.
    let uid = unsafe { libc::geteuid() };
    let home_hash = sha1_smol::Sha1::from(home.canonicalize()?.as_os_str().as_encoded_bytes())
        .digest()
        .to_string();
    let path = PathBuf::from(format!("/tmp/grant-firefox-{uid}-{}", &home_hash[..12]));
    match DirBuilder::new().mode(0o700).create(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let metadata = fs::symlink_metadata(&path)?;
    if !metadata.is_dir() || metadata.uid() != uid || metadata.mode() & 0o777 != 0o700 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "runtime directory",
        ));
    }
    Ok(path)
}

fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn valid_access(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
}

fn valid_iam(url: &str) -> bool {
    url.strip_prefix("https://")
        .and_then(|url| url.strip_suffix(".signin.aws.amazon.com/console/"))
        .is_some_and(aws::valid_account)
}

fn portal_path(url: &Url) -> Option<&'static str> {
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.query().is_some()
    {
        return None;
    }
    let host = url.host_str()?;
    if let Some(subdomain) = host.strip_suffix(".awsapps.com")
        && !subdomain.is_empty()
        && subdomain
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && matches!(url.path(), "/start" | "/start/")
    {
        return Some("/start/");
    }
    if let Some((instance, region)) = host.strip_suffix(".app.aws")?.split_once(".portal.")
        && instance
            .strip_prefix("ssoins-")
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
        && aws::valid_region(region)
        && url.path() == "/"
    {
        return Some("/");
    }
    None
}

/// The access portal's shortcut to a role's console, landing on
/// `destination` when there is one.
fn sso_shortcut(
    mut portal: Url,
    account: &str,
    role: &str,
    destination: Option<&str>,
) -> Option<Url> {
    if !aws::valid_account(account) || !aws::valid_role(role) {
        return None;
    }
    if let Some(destination) = destination
        && federation::console_destination(destination)
            .map_or(true, |url| url.as_str() != destination)
    {
        return None;
    }
    portal.set_path(portal_path(&portal)?);
    let mut query = form_urlencoded::Serializer::new(String::new());
    query
        .append_pair("account_id", account)
        .append_pair("role_name", role);
    if let Some(destination) = destination {
        query.append_pair("destination", destination);
    }
    let query = query.finish();
    portal.set_fragment(Some(&format!("/console?{query}")));
    Some(portal)
}

fn valid_sso(text: &str) -> bool {
    let Ok(url) = Url::parse(text) else {
        return false;
    };
    let Some(query) = url
        .fragment()
        .and_then(|fragment| fragment.strip_prefix("/console?"))
    else {
        return false;
    };
    let mut pairs = form_urlencoded::parse(query.as_bytes());
    let (account, role, destination, rest) =
        (pairs.next(), pairs.next(), pairs.next(), pairs.next());
    let destination = match destination {
        None => None,
        Some((key, value)) if key == "destination" => Some(value),
        Some(_) => return false,
    };
    match (account, role, rest) {
        (Some((account, id)), Some((role, name)), None)
            if account == "account_id" && role == "role_name" =>
        {
            sso_shortcut(url.clone(), &id, &name, destination.as_deref())
                .is_some_and(|canonical| canonical.as_str() == text)
        }
        _ => false,
    }
}

fn firefox_error(error: aws::Error) -> String {
    match error {
        aws::Error::BrowserMissing => {
            "Firefox no está instalado o macOS no lo detecta. Instálalo y vuelve a intentar.".into()
        }
        aws::Error::BrowserLaunch => {
            "macOS no pudo abrir Firefox. Comprueba su instalación y vuelve a intentar.".into()
        }
        other => other.to_string(),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| duration.as_millis().try_into().ok())
        .unwrap_or_default()
}

fn portal_url(
    catalog: &Catalog,
    profile: &Profile,
    destination: Option<&Url>,
) -> Result<String, String> {
    let connection = catalog
        .connections
        .iter()
        .find(|item| item.id == profile.connection)
        .ok_or("El perfil necesita una conexión de Identity Center.")?;
    let portal =
        Url::parse(&connection.start_url).map_err(|_| "La URL del portal de AWS no es válida.")?;
    if portal.fragment().is_some() {
        return Err(
            "Usa la URL de inicio del portal de Identity Center en la conexión SSO.".into(),
        );
    }
    let url = sso_shortcut(
        portal,
        &profile.account_id,
        &profile.role,
        destination.map(Url::as_str),
    )
    .ok_or("Comprueba la URL del portal de Identity Center, la cuenta y el rol del perfil.")?;
    Ok(url.into())
}

/// Opens a profile's console, on `destination` when there is one (IAM web
/// always lands on its account's sign-in page). `federate` turns a profile
/// into a federated sign-in URL with the session AWS CLI already holds; it
/// runs only when the linked Grant Containers extension can receive that URL.
pub fn open(
    paths: &Paths,
    id: &str,
    launcher: &Launcher,
    cancel: &Cancellation,
    destination: Option<&Url>,
    federate: impl FnOnce(&Catalog, &Profile) -> Result<String, String>,
) -> Result<Opened, String> {
    cancel.check().map_err(|error| error.to_string())?;
    let catalog = paths.load()?;
    let profile = catalog
        .profile(id)
        .ok_or("El acceso ya no existe en Grant.")?;
    if let Access::Iam = profile.access {
        access::iam_url(&profile.account_id)?;
    }
    if !valid_access(id) {
        return Err("El acceso tiene un identificador incompatible.".into());
    }
    match (
        paths.home.join(MANIFEST).is_file(),
        paths.home.join(LINK).is_file(),
    ) {
        (false, false) if matches!(profile.access, Access::Sso) => {
            // Without the extension a federated URL would have to pass through
            // `open`'s arguments. Use the portal shortcut in Firefox's own session.
            let url = portal_url(&catalog, profile, destination)?;
            launcher
                .open(Browser::Firefox, &url, cancel)
                .map_err(firefox_error)?;
            return Ok(Opened::Browser);
        }
        (false, _) => {
            return Err("Instala el host local de Grant Containers y vuelve a intentar.".into());
        }
        // Grant Containers links its Firefox profile by itself on first contact.
        (true, _) => {}
    }
    // Sign-in can take a while; resolve the URL before claiming Firefox.
    let (kind, url) = match profile.access {
        Access::Iam => (Kind::Iam, access::iam_url(&profile.account_id)?),
        Access::Sso | Access::Assume { .. } | Access::Cli { .. } => {
            let url = federate(&catalog, profile)?;
            if !federation::valid_federated(&url) {
                return Err(CHANNEL.into());
            }
            (Kind::Federated, url)
        }
    };

    let root = runtime_dir(&paths.home).map_err(|_| CHANNEL)?;
    let request = tempfile::Builder::new()
        .prefix("open-")
        .tempdir_in(&root)
        .map_err(|_| CHANNEL)?;
    let listener = UnixListener::bind(request.path().join(SOCKET)).map_err(|_| CHANNEL)?;
    listener.set_nonblocking(true).map_err(|_| CHANNEL)?;
    launcher.activate_firefox(cancel).map_err(firefox_error)?;

    let deadline = Instant::now() + WAIT;
    let mut stream = loop {
        cancel.check().map_err(|error| error.to_string())?;
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err(SETUP.into());
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(_) => return Err(CHANNEL.into()),
        }
    };
    // A connection claims this request, including when Firefox fails to open it.
    drop(listener);
    drop(request);
    // macOS can inherit the listener's nonblocking mode on accept.
    stream.set_nonblocking(false).map_err(|_| CHANNEL)?;
    stream
        .set_write_timeout(Some(DELIVER))
        .map_err(|_| CHANNEL)?;
    stream
        .set_read_timeout(Some(DELIVER))
        .map_err(|_| CHANNEL)?;
    let delivery = Delivery {
        v: VERSION,
        id: catalog::id(),
        access_id: id.into(),
        alias: profile.alias.trim().chars().take(64).collect(),
        kind,
        url,
        expires_at_ms: now_ms() + DELIVER.as_millis() as u64,
    };
    cancel.check().map_err(|error| error.to_string())?;
    write_frame(&mut stream, &delivery).map_err(|_| CHANNEL)?;
    let receipt: Receipt = decode(&mut stream).map_err(|_| {
        "Firefox dejó de responder tras recibir la solicitud. Comprueba si la pestaña ya se abrió antes de reintentar."
    })?;
    if receipt.v != VERSION || receipt.id != delivery.id || receipt.access_id != delivery.access_id
    {
        return Err(CHANNEL.into());
    }
    receipt.outcome.result()?;
    Ok(Opened::Container)
}

/// Opens a profile's console the way **Abrir consola** does: federating SSO,
/// AssumeRole and CLI profiles with the session AWS CLI holds and renewing it
/// with `browser` when it expired. Shared by the window, the terminal and the
/// MCP server, which can also ask for a `destination` page.
#[allow(clippy::too_many_arguments)]
pub fn open_profile(
    paths: &Paths,
    aws: Option<&aws::Aws>,
    id: &str,
    browser: Option<Browser>,
    launcher: &Launcher,
    cancel: &Cancellation,
    destination: Option<&Url>,
    waiting: &(dyn Fn() + Sync),
) -> Result<Opened, String> {
    open(
        paths,
        id,
        launcher,
        cancel,
        destination,
        |catalog, profile| {
            let aws = aws.ok_or_else(|| aws::Error::CliMissing.to_string())?;
            let login = aws::Login {
                browser,
                cancel,
                waiting,
            };
            let credentials = aws
                .console_credentials(catalog, profile, login)
                .map_err(|error| error.to_string())?;
            federation::signin_url(&credentials, &profile.region, destination, cancel)
        },
    )
}

fn read_frame(input: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut header = [0; 4];
    if input.read(&mut header[..1])? == 0 {
        return Ok(None);
    }
    input.read_exact(&mut header[1..])?;
    let size = u32::from_ne_bytes(header) as usize;
    if size == 0 || size > MAX_FRAME {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; size];
    input.read_exact(&mut bytes)?;
    Ok(Some(bytes))
}

fn decode<T: DeserializeOwned>(input: &mut impl Read) -> io::Result<T> {
    let bytes = read_frame(input)?.ok_or(io::ErrorKind::UnexpectedEof)?;
    serde_json::from_slice(&bytes).map_err(|_| io::ErrorKind::InvalidData.into())
}

fn write_frame(output: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(value).map_err(|_| io::ErrorKind::InvalidData)?;
    if bytes.len() > MAX_FRAME {
        return Err(io::ErrorKind::InvalidData.into());
    }
    output.write_all(&(bytes.len() as u32).to_ne_bytes())?;
    output.write_all(&bytes)?;
    output.flush()
}

struct Pending {
    stream: UnixStream,
    id: String,
    access_id: String,
    expires_at_ms: u64,
}

struct Host {
    root: PathBuf,
    link: PathBuf,
    pending: Option<Pending>,
}

impl Host {
    fn claim(&mut self) -> io::Result<Reply> {
        if self
            .pending
            .as_ref()
            .is_some_and(|request| request.expires_at_ms > now_ms())
        {
            return Ok(Reply::Idle);
        }
        self.pending = None;
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if !entry.file_name().as_encoded_bytes().starts_with(b"open-") {
                continue;
            }
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Ok(mut stream) = UnixStream::connect(entry.path().join(SOCKET)) else {
                continue;
            };
            stream.set_read_timeout(Some(Duration::from_secs(2)))?;
            stream.set_write_timeout(Some(DELIVER))?;
            let delivery: Delivery = decode(&mut stream)?;
            if delivery.v != VERSION
                || !valid_id(&delivery.id)
                || !valid_access(&delivery.access_id)
                || delivery.alias.chars().count() > 64
                || !delivery.kind.valid_url(&delivery.url)
                || delivery.expires_at_ms <= now_ms()
                || delivery.expires_at_ms > now_ms() + DELIVER.as_millis() as u64
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.pending = Some(Pending {
                stream,
                id: delivery.id.clone(),
                access_id: delivery.access_id.clone(),
                expires_at_ms: delivery.expires_at_ms,
            });
            return Ok(Reply::Deliver { delivery });
        }
        Ok(Reply::Idle)
    }

    fn handle(&mut self, operation: Operation) -> io::Result<Reply> {
        match operation {
            Operation::Ping { receiver } if valid_id(&receiver) => Ok(Reply::Ready {
                linked: linked(&self.link, &receiver)?,
            }),
            Operation::Link { receiver } if valid_id(&receiver) => {
                catalog::write_json(&self.link, &receiver)?;
                Ok(Reply::Ready { linked: true })
            }
            Operation::Claim { receiver } if valid_id(&receiver) => {
                claim(&self.link, &receiver)?;
                Ok(Reply::Ready {
                    linked: linked(&self.link, &receiver)?,
                })
            }
            Operation::Poll { receiver } if valid_id(&receiver) => {
                if linked(&self.link, &receiver)? {
                    self.claim()
                } else {
                    Ok(Reply::Error { code: "unlinked" })
                }
            }
            Operation::Complete { receipt } => {
                let Some(pending) = self.pending.as_ref().filter(|pending| {
                    receipt.v == VERSION
                        && pending.id == receipt.id
                        && pending.access_id == receipt.access_id
                        && pending.expires_at_ms >= now_ms()
                }) else {
                    return Ok(Reply::Error {
                        code: "unknown_or_expired",
                    });
                };
                write_frame(&mut &pending.stream, &receipt)?;
                self.pending = None;
                Ok(Reply::Accepted)
            }
            _ => Ok(Reply::Error {
                code: "invalid_message",
            }),
        }
    }
}

/// Creates the link file without replacing one another profile already wrote.
fn claim(path: &Path, receiver: &str) -> io::Result<()> {
    if path.exists() {
        return Ok(());
    }
    let directory = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer_pretty(&mut staged, receiver)?;
    staged.as_file().sync_all()?;
    match staged.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.error),
    }
}

fn linked(path: &Path, receiver: &str) -> io::Result<bool> {
    Ok(catalog::read_json::<String>(path)?.as_deref() == Some(receiver))
}

pub fn native_host() -> io::Result<()> {
    let home = home()?;
    let host = Host {
        root: runtime_dir(&home)?,
        link: home.join(LINK),
        pending: None,
    };
    serve(host, &mut io::stdin().lock(), &mut io::stdout().lock())
}

fn serve(mut host: Host, input: &mut impl Read, output: &mut impl Write) -> io::Result<()> {
    while let Some(bytes) = read_frame(input)? {
        let (id, body) = match serde_json::from_slice::<Request>(&bytes) {
            Ok(request) if valid_id(&request.id) => {
                let body = if request.v == VERSION {
                    host.handle(request.body).unwrap_or(Reply::Error {
                        code: "local_channel",
                    })
                } else {
                    Reply::Error { code: "version" }
                };
                (Some(request.id), body)
            }
            _ => (
                None,
                Reply::Error {
                    code: "invalid_message",
                },
            ),
        };
        write_frame(
            output,
            &Response {
                v: VERSION,
                id,
                body,
            },
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
