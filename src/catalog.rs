use std::{
    env, fs,
    fs::{File, OpenOptions},
    io::{self, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::browser::Browser;

const SCHEMA_VERSION: u32 = 4;

pub fn id() -> String {
    Uuid::new_v4().simple().to_string()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Organization {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub color: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connection {
    pub id: String,
    pub name: String,
    pub start_url: String,
    pub region: String,
    pub session: String,
    /// Lines of an `sso-session` adopted from the AWS config besides its Start
    /// URL and region, kept verbatim. Empty for connections Grant created.
    #[serde(default)]
    pub extra: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Access {
    #[default]
    Sso,
    Iam,
    Assume {
        source: Source,
        role_arn: String,
    },
    /// A profile adopted from the AWS config whose content Grant keeps as is:
    /// access keys, `credential_process`, legacy SSO and the like.
    Cli {
        mechanism: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Source {
    Grant { id: String },
    External { name: String, config: PathBuf },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    #[serde(default)]
    pub access: Access,
    pub id: String,
    /// `None` keeps the profile in the built-in "Sin organizar" group.
    #[serde(default)]
    pub organization: Option<String>,
    pub connection: String,
    pub alias: String,
    pub cli_name: String,
    pub account_id: String,
    pub account_name: String,
    pub role: String,
    pub region: String,
    pub browser: Option<Browser>,
    /// Legacy reference to an `sso-session` Grant did not own (catalog v3).
    /// Adopting the AWS config clears it.
    #[serde(default)]
    pub external_session: Option<String>,
    /// Lines of an adopted section that Grant does not model, kept verbatim.
    #[serde(default)]
    pub extra: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalog {
    pub version: u32,
    pub onboarded: bool,
    pub browser: Option<Browser>,
    pub selected: Option<String>,
    pub organizations: Vec<Organization>,
    pub connections: Vec<Connection>,
    pub profiles: Vec<Profile>,
}

impl Default for Catalog {
    fn default() -> Self {
        Self {
            version: SCHEMA_VERSION,
            onboarded: false,
            browser: None,
            selected: None,
            organizations: Vec::new(),
            connections: Vec::new(),
            profiles: Vec::new(),
        }
    }
}

impl Catalog {
    pub fn migrate(mut self) -> Result<Self, String> {
        match self.version {
            1..=SCHEMA_VERSION => {
                self.version = SCHEMA_VERSION;
                Ok(self)
            }
            _ => Err("La versión del catálogo requiere otra versión de Grant.".into()),
        }
    }

    /// Reads a stored catalog, moving the organization that versions 1 and 2
    /// kept on connections or access kinds onto each profile.
    pub fn from_value(mut value: serde_json::Value) -> Result<Self, String> {
        let version = value.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
        if version < 3 {
            let owners: std::collections::HashMap<String, String> = value["connections"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|connection| {
                    Some((
                        connection.get("id")?.as_str()?.to_owned(),
                        connection.get("organization")?.as_str()?.to_owned(),
                    ))
                })
                .collect();
            if let Some(profiles) = value["profiles"].as_array_mut() {
                for profile in profiles {
                    let owner = profile
                        .get_mut("access")
                        .and_then(|access| access.as_object_mut())
                        .and_then(|access| access.remove("organization"))
                        .and_then(|org| org.as_str().map(str::to_owned))
                        .or_else(|| {
                            let connection = profile.get("connection")?.as_str()?;
                            owners.get(connection).cloned()
                        });
                    if let Some(profile) = profile.as_object_mut() {
                        profile.insert("organization".into(), owner.into());
                    }
                }
            }
        }
        let catalog: Self = serde_json::from_value(value)
            .map_err(|_| "No se pudo leer el catálogo de Grant.".to_string())?;
        catalog.migrate()
    }

    pub fn organization(&self, id: &str) -> Option<&Organization> {
        self.organizations.iter().find(|org| org.id == id)
    }

    pub fn profile(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|profile| profile.id == id)
    }

    /// The profile's organization, or `None` for "Sin organizar" (also when
    /// its organization was deleted).
    pub fn organization_for<'a>(&'a self, profile: &'a Profile) -> Option<&'a str> {
        profile
            .organization
            .as_deref()
            .filter(|id| self.organization(id).is_some())
    }

    pub fn connection(&self, id: &str) -> Option<&Connection> {
        self.connections
            .iter()
            .find(|connection| connection.id == id)
    }
}

impl Profile {
    pub fn cli_name(&self) -> Option<&str> {
        (!matches!(self.access, Access::Iam)).then_some(&self.cli_name)
    }
}

#[derive(Clone, Debug)]
pub struct Paths {
    pub root: PathBuf,
    pub config: PathBuf,
    pub home: PathBuf,
}

impl Paths {
    pub fn resolve() -> Result<Self, String> {
        let home = env::var_os("HOME")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .ok_or("No se encontró HOME.")?;
        let root = env::var_os("GRANT_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("Library/Application Support/Grant"));
        let config = env::var_os("AWS_CONFIG_FILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".aws/config"));
        let config = match config.strip_prefix("~") {
            Ok(suffix) => home.join(suffix),
            Err(_) => config,
        };
        let absolute = |path: PathBuf| {
            std::path::absolute(path)
                .map_err(|_| "La ruta de almacenamiento no es válida.".to_string())
        };
        Ok(Self {
            root: absolute(root)?,
            config: absolute(config)?,
            home: absolute(home)?,
        })
    }

    pub fn catalog(&self) -> PathBuf {
        self.root.join("catalog.json")
    }

    pub fn journal(&self) -> PathBuf {
        self.root.join("publication.json")
    }

    pub fn load(&self) -> Result<Catalog, String> {
        match read_json::<serde_json::Value>(&self.catalog())
            .map_err(|_| "No se pudo leer el catálogo de Grant.")?
        {
            Some(value) => Catalog::from_value(value),
            None => Ok(Catalog::default()),
        }
    }

    pub fn lock(&self) -> Result<FileLock, String> {
        fs::create_dir_all(&self.root).map_err(|_| "No se pudo crear la carpeta del catálogo.")?;
        lock(&self.root.join("catalog.lock")).map_err(|_| {
            "Grant no pudo reservar el catálogo. Si hay otra escritura activa, vuelve a intentar.".into()
        })
    }

    pub fn check_base(&self, base: &Catalog) -> Result<(), String> {
        if self.load()? != *base {
            return Err("El catálogo cambió en otra ventana. Vuelve a abrir Grant.".into());
        }
        Ok(())
    }

    pub fn save(&self, base: &Catalog, next: &Catalog) -> Result<(), String> {
        let _lock = self.lock()?;
        if self.journal().symlink_metadata().is_ok() {
            return Err("Hay una publicación pendiente. Reinténtala antes de guardar.".into());
        }
        self.check_base(base)?;
        self.replace(next)
    }

    pub fn replace(&self, catalog: &Catalog) -> Result<(), String> {
        write_json(&self.catalog(), catalog).map_err(|_| "No se pudo guardar el catálogo.".into())
    }
}

pub struct FileLock(File);

impl Drop for FileLock {
    fn drop(&mut self) {
        // A CLI child may briefly inherit this descriptor between fork and exec.
        let _ = self.0.unlock();
    }
}

pub fn lock(path: &Path) -> io::Result<FileLock> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)?;
    lock.try_lock().map_err(io::Error::from)?;
    Ok(FileLock(lock))
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    read(path)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::from))
        .transpose()
}

pub fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    let previous = read(path)?;
    atomic_replace(path, &bytes, previous.as_deref())
}

pub fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(data) => Ok(Some(data)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn atomic_replace(path: &Path, bytes: &[u8], previous: Option<&[u8]>) -> io::Result<()> {
    let directory = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    let metadata = fs::symlink_metadata(path);
    match &metadata {
        Ok(meta) if meta.is_file() && meta.nlink() == 1 => {
            // Replacing a file owned by someone else could change its access semantics.
            let staged = temp.as_file().metadata()?;
            if meta.uid() != staged.uid() || meta.permissions().readonly() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            if meta.gid() != staged.gid() {
                std::os::unix::fs::chown(temp.path(), None, Some(meta.gid()))?;
            }
            #[cfg(target_os = "macos")]
            copy_extended_permissions(path, temp.as_file())?;
            temp.as_file()
                .set_permissions(fs::Permissions::from_mode(meta.mode() & 0o7777))?;
        }
        Ok(_) => return Err(io::ErrorKind::InvalidInput.into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(io::Error::from(error.kind())),
    }
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    let signature = |meta: &fs::Metadata| {
        (
            meta.dev(),
            meta.ino(),
            meta.mode(),
            meta.uid(),
            meta.gid(),
            meta.ctime(),
            meta.ctime_nsec(),
        )
    };
    if read(path)?.as_deref() != previous
        || fs::symlink_metadata(path).ok().as_ref().map(signature)
            != metadata.ok().as_ref().map(signature)
    {
        return Err(io::Error::other("external change"));
    }
    temp.persist(path)?;
    sync_directory(directory)
}

pub fn sync_directory(directory: &Path) -> io::Result<()> {
    File::open(directory)?.sync_all()
}

#[cfg(target_os = "macos")]
fn copy_extended_permissions(source: &Path, target: &File) -> io::Result<()> {
    use std::os::fd::AsRawFd;

    let source = File::open(source)?;
    // SAFETY: Both descriptors remain open during this call. The null state
    // asks copyfile to allocate its own state. Neither flag copies file data.
    let status = unsafe {
        libc::fcopyfile(
            source.as_raw_fd(),
            target.as_raw_fd(),
            std::ptr::null_mut(),
            libc::COPYFILE_ACL | libc::COPYFILE_XATTR,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_two_moves_organizations_onto_profiles() {
        let stored = serde_json::json!({
            "version": 2, "onboarded": true, "browser": null, "selected": "org-a",
            "organizations": [{"id": "org-a", "name": "A", "icon": "A", "color": 1}],
            "connections": [{"id": "c1", "organization": "org-a", "name": "SSO",
                "start_url": "https://a.awsapps.com/start", "region": "us-east-1", "session": "grant-c1"}],
            "profiles": [
                {"access": {"type": "sso"}, "id": "p1", "connection": "c1", "alias": "SSO",
                 "cli_name": "a-sso", "account_id": "111122223333", "account_name": "", "role": "R",
                 "region": "", "browser": null},
                {"access": {"type": "iam", "organization": "org-a"}, "id": "p2", "connection": "",
                 "alias": "IAM", "cli_name": "", "account_id": "111122223333", "account_name": "",
                 "role": "", "region": "", "browser": null},
                {"access": {"type": "assume", "organization": "gone", "source": {"type": "grant", "id": "p1"},
                 "role_arn": "arn:aws:iam::111122223333:role/R"}, "id": "p3", "connection": "",
                 "alias": "AR", "cli_name": "a-ar", "account_id": "111122223333", "account_name": "",
                 "role": "R", "region": "", "browser": null}
            ]
        });
        let catalog = Catalog::from_value(stored).unwrap();
        assert_eq!(catalog.version, SCHEMA_VERSION);
        let org = |id: &str| catalog.profile(id).unwrap().organization.clone();
        assert_eq!(org("p1").as_deref(), Some("org-a"));
        assert_eq!(org("p2").as_deref(), Some("org-a"));
        assert_eq!(catalog.profile("p2").unwrap().access, Access::Iam);
        // A deleted organization leaves the profile in "Sin organizar".
        assert_eq!(org("p3").as_deref(), Some("gone"));
        assert_eq!(
            catalog.organization_for(catalog.profile("p3").unwrap()),
            None
        );
        let saved = serde_json::to_value(&catalog).unwrap();
        assert!(saved["connections"][0].get("organization").is_none());
    }
}
