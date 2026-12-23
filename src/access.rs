use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use crate::{
    aws::{self, Error},
    catalog::{Access, Catalog, Connection, Profile, Source},
    publication::{self, Config, Patch, Section},
};

pub fn iam_url(account: &str) -> Result<String, String> {
    validate_account(account)?;
    Ok(format!("https://{account}.signin.aws.amazon.com/console/"))
}

fn validate_account(account: &str) -> Result<(), String> {
    if aws::valid_account(account) {
        Ok(())
    } else {
        Err("La cuenta debe tener exactamente 12 dígitos ASCII.".into())
    }
}

pub fn role_arn(account: &str, role: &str, advanced: &str) -> Result<String, String> {
    validate_account(account)?;
    if !aws::valid_role(role) {
        return Err("Escribe un nombre de rol IAM válido (hasta 64 caracteres).".into());
    }
    let prefix = format!("arn:aws:iam::{account}:role");
    let path = if advanced.starts_with("arn:") {
        advanced
            .strip_prefix(&prefix)
            .and_then(|resource| resource.strip_suffix(role))
            .ok_or(
                "El ARN debe ser de un rol de AWS comercial y coincidir con la cuenta y el nombre.",
            )?
    } else if advanced.is_empty() {
        "/"
    } else {
        advanced
    };
    if path.len() > 512
        || !path.starts_with('/')
        || !path.ends_with('/')
        || !path.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(
            "Escribe una ruta IAM válida, con / al inicio y al final (hasta 512 caracteres)."
                .into(),
        );
    }
    Ok(format!("{prefix}{path}{role}"))
}

pub fn config_path(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.into())
}

#[derive(Clone)]
pub struct SourceChoice {
    pub source: Source,
    pub label: String,
}

pub fn choices(
    path: &Path,
    catalog: &Catalog,
    editing: Option<&str>,
) -> Result<Vec<SourceChoice>, String> {
    let text = publication::config_text(path)?;
    let config = publication::config(&text);
    let mut choices = Vec::new();
    let mut reserved = HashSet::new();
    for profile in &catalog.profiles {
        let Some(name) = profile.cli_name() else {
            continue;
        };
        reserved.insert(name);
        let usable = match config.profile(name)? {
            Some(values) => !matches!(profile.access, Access::Cli { .. }) || !interactive(&values),
            None => false,
        };
        if Some(profile.id.as_str()) != editing && usable {
            choices.push(SourceChoice {
                source: Source::Grant {
                    id: profile.id.clone(),
                },
                label: format!("Grant · {} ({name})", profile.alias),
            });
        }
    }
    let mut names: Vec<_> = config
        .names()
        .filter(|name| safe_source_name(name))
        .collect();
    names.sort_unstable();
    names.dedup();
    let path = config_path(path);
    for name in names {
        if reserved.contains(name.as_str()) {
            continue;
        }
        let Some(values) = config.profile(&name)? else {
            continue;
        };
        if interactive(&values) {
            continue;
        }
        let mechanism = if values.contains_key("credential_process") {
            " · proceso externo"
        } else {
            ""
        };
        choices.push(SourceChoice {
            label: format!("AWS config · {name}{mechanism}"),
            source: Source::External {
                name,
                config: path.clone(),
            },
        });
    }
    Ok(choices)
}

fn safe_source_name(name: &str) -> bool {
    !name.is_empty() && name.trim() == name && !name.contains(char::is_control)
}

pub fn source_name<'a>(catalog: &'a Catalog, source: &'a Source) -> Result<&'a str, Error> {
    match source {
        Source::Grant { id } => catalog
            .profile(id)
            .and_then(Profile::cli_name)
            .ok_or_else(|| Error::SourceMissing("perfil de Grant".into())),
        Source::External { name, .. } if safe_source_name(name) => Ok(name),
        Source::External { .. } => Err(Error::Config(
            "El nombre del perfil externo no es válido.".into(),
        )),
    }
}

pub fn section(catalog: &Catalog, profile: &Profile) -> Result<Option<Section>, String> {
    match &profile.access {
        Access::Iam => Ok(None),
        Access::Sso if profile.external_session.is_some() => Ok(None),
        Access::Sso => catalog
            .connections
            .iter()
            .find(|connection| connection.id == profile.connection)
            .map(|connection| Some(Section::profile(profile, connection)))
            .ok_or_else(|| "Falta la conexión de Identity Center.".into()),
        Access::Assume {
            source, role_arn, ..
        } => {
            let name = source_name(catalog, source).map_err(|error| error.to_string())?;
            Ok(Some(Section::assume(profile, name, role_arn)))
        }
        Access::Cli { .. } => Ok(Some(Section::opaque(profile))),
    }
}

pub enum Origin<'a> {
    GrantSso(&'a Profile),
    ExternalSso(String),
    Cli,
}

fn interactive(values: &std::collections::HashMap<String, String>) -> bool {
    values.contains_key("mfa_serial") || values.contains_key("login_session")
}

pub fn resolve_origin<'a>(
    path: &Path,
    config: &Config<'_>,
    catalog: &'a Catalog,
    profile: &'a Profile,
) -> Result<Origin<'a>, Error> {
    let mut name = profile.cli_name.clone();
    let mut visited = HashSet::new();
    loop {
        if !visited.insert(name.clone()) {
            return Err(Error::Config(format!(
                "La cadena de origen contiene un ciclo en «{name}». Elige otro origen."
            )));
        }
        let mut values = config
            .profile(&name)
            .map_err(Error::Config)?
            .ok_or_else(|| {
                if name == profile.cli_name {
                    Error::Config(format!(
                        "Falta la sección CLI de «{name}». Restaura el config de AWS."
                    ))
                } else {
                    Error::SourceMissing(name.clone())
                }
            })?;
        if let Some(managed) = catalog
            .profiles
            .iter()
            .find(|p| p.cli_name() == Some(name.as_str()))
        {
            if let Some(section) = section(catalog, managed).map_err(Error::Config)? {
                config.owns(&section).map_err(Error::Config)?;
            }
            match &managed.access {
                Access::Sso => {
                    if managed.external_session.is_none() {
                        let connection = catalog
                            .connections
                            .iter()
                            .find(|connection| connection.id == managed.connection)
                            .ok_or_else(|| {
                                Error::Config("Falta la conexión del origen SSO.".into())
                            })?;
                        config
                            .owns(&Section::session(connection))
                            .map_err(Error::Config)?;
                    }
                    return Ok(Origin::GrantSso(managed));
                }
                Access::Assume {
                    source,
                    role_arn: arn,
                    ..
                } => {
                    role_arn(&managed.account_id, &managed.role, arn).map_err(Error::Config)?;
                    if let Source::External { config, .. } = source
                        && *config != config_path(path)
                    {
                        return Err(Error::Config("Cambió la ruta del config de origen. Edita el perfil y vuelve a elegir el origen.".into()));
                    }
                    name = source_name(catalog, source)?.to_owned();
                    continue;
                }
                Access::Iam => return Err(Error::SourceMissing(name)),
                // Grant owns the section but its content resolves like any other.
                Access::Cli { .. } => {}
            }
        }
        if interactive(&values) {
            return Err(Error::InteractiveSource);
        }
        if let Some(source) = values.remove("source_profile") {
            if values.get("role_arn").is_none_or(String::is_empty)
                || values.contains_key("credential_source")
            {
                return Err(Error::Config(format!(
                    "El origen «{name}» tiene una configuración de rol inválida."
                )));
            }
            // A self-reference with static credentials is valid in botocore.
            if source == name
                && values.contains_key("aws_access_key_id")
                && values.contains_key("aws_secret_access_key")
            {
                return Ok(Origin::Cli);
            }
            name = source;
            continue;
        }
        return Ok(values
            .remove("sso_session")
            .map_or(Origin::Cli, Origin::ExternalSso));
    }
}

pub fn validate_changes(
    path: &Path,
    config: &Config<'_>,
    base: &Catalog,
    next: &Catalog,
) -> Result<(), String> {
    for profile in &next.profiles {
        if matches!(profile.access, Access::Assume { .. })
            && base.profile(&profile.id) != Some(profile)
        {
            resolve_origin(path, config, next, profile).map_err(|error| error.to_string())?;
        }
    }
    for removed in base
        .profiles
        .iter()
        .filter(|profile| next.profile(&profile.id).is_none())
    {
        let Some(name) = removed.cli_name() else {
            continue;
        };
        let mut dependents = Vec::new();
        for profile in &next.profiles {
            if let Access::Assume {
                source: Source::Grant { id },
                ..
            } = &profile.access
                && id == &removed.id
            {
                dependents.push(profile.cli_name.clone());
            }
        }
        if section(base, removed)?.is_some() {
            for candidate in config.names().filter(|candidate| candidate != name) {
                if config
                    .profile(&candidate)?
                    .and_then(|mut values| values.remove("source_profile"))
                    .as_deref()
                    == Some(name)
                {
                    dependents.push(candidate);
                }
            }
        }
        dependents.sort_unstable();
        dependents.dedup();
        if !dependents.is_empty() {
            return Err(format!(
                "Usan este origen: {}. Cambia el origen o elimina esos perfiles y reintenta.",
                dependents.join(", ")
            ));
        }
    }
    Ok(())
}

/// What the AWS config holds that is not Grant's yet, and the catalog and
/// patches that adopt it: each `sso-session` becomes a connection and each
/// profile lands in "Sin organizar".
pub struct Discovery {
    pub catalog: Catalog,
    pub patches: Vec<Patch>,
    /// Names of the adopted `sso-session` sections.
    pub connections: Vec<String>,
    /// CLI name and kind of each adopted profile.
    pub profiles: Vec<(String, String)>,
    /// Sections Grant leaves alone, with the reason.
    pub skipped: Vec<(String, String)>,
}

impl Discovery {
    pub fn is_empty(&self) -> bool {
        self.patches.is_empty()
    }
}

const ORPHAN: &str = "Tiene una marca de Grant que este catálogo no conoce. Usa Volver a leer en Ajustes para recuperarla.";

const SECRETS: [&str; 3] = [
    "aws_access_key_id",
    "aws_secret_access_key",
    "aws_session_token",
];

/// A profile name Grant can write back as `[profile name]` unchanged.
fn adoptable_name(name: &str) -> bool {
    safe_source_name(name)
        && !name.contains(|ch: char| ch.is_whitespace() || "[]\"'#;=".contains(ch))
}

/// The value lines whose key is not one of `known`, verbatim. `None` when a
/// nested line follows a known key, because Grant would move it.
fn extra(lines: &[String], known: &[&str]) -> Option<Vec<String>> {
    let mut kept = Vec::new();
    let mut dropped = false;
    for line in lines {
        if line.starts_with(char::is_whitespace) {
            if dropped {
                return None;
            }
            kept.push(line.clone());
            continue;
        }
        let key = line
            .split_once(['=', ':'])
            .map(|(key, _)| key.trim().to_ascii_lowercase());
        dropped = key.is_some_and(|key| known.contains(&key.as_str()));
        if !dropped {
            kept.push(line.clone());
        }
    }
    Some(kept)
}

/// Account and role of a commercial role ARN that Grant would write the same.
fn parse_role_arn(arn: &str) -> Option<(String, String)> {
    let (account, resource) = arn.strip_prefix("arn:aws:iam::")?.split_once(":role/")?;
    let role = resource.rsplit('/').next()?;
    (role_arn(account, role, arn).ok()? == arn).then(|| (account.to_owned(), role.to_owned()))
}

struct Candidate {
    lines: Vec<String>,
    /// Orphan marker ids the adoption replaces.
    markers: Vec<String>,
    values: HashMap<String, String>,
    profile: Profile,
}

/// Gives an adopted profile the richest kind Grant can manage without losing
/// anything: Identity Center, AssumeRole or, otherwise, an opaque CLI profile.
fn shape(
    candidate: &Candidate,
    catalog: &Catalog,
    ids: &HashMap<String, String>,
    path: &Path,
    opaque: bool,
) -> Profile {
    let values = &candidate.values;
    let has = |key: &str| values.contains_key(key);
    let get = |key: &str| values.get(key).map_or("", String::as_str);
    let mut profile = Profile {
        connection: String::new(),
        region: get("region").to_owned(),
        extra: Vec::new(),
        ..candidate.profile.clone()
    };
    let plain = !opaque
        && !SECRETS.iter().any(|key| has(key))
        && (profile.region.is_empty() || aws::valid_region(&profile.region))
        && !has("credential_process")
        && !has("sso_start_url")
        && !has("web_identity_token_file");
    if plain && has("sso_session") && !has("role_arn") && !has("credential_source") {
        let connection = catalog
            .connections
            .iter()
            .find(|connection| connection.session == get("sso_session"));
        let lines = extra(
            &candidate.lines,
            &["sso_session", "sso_account_id", "sso_role_name", "region"],
        );
        if let (Some(connection), Some(lines)) = (connection, lines)
            && aws::valid_account(get("sso_account_id"))
            && aws::valid_role(get("sso_role_name"))
        {
            profile.access = Access::Sso;
            profile.connection = connection.id.clone();
            profile.account_id = get("sso_account_id").to_owned();
            profile.role = get("sso_role_name").to_owned();
            profile.extra = lines;
            return profile;
        }
    }
    if plain && has("source_profile") && !has("sso_session") && !has("credential_source") {
        let lines = extra(&candidate.lines, &["role_arn", "source_profile", "region"]);
        if let (Some((account, role)), Some(lines)) = (parse_role_arn(get("role_arn")), lines) {
            let name = get("source_profile");
            let source = match ids.get(name).or_else(|| {
                catalog
                    .profiles
                    .iter()
                    .find(|profile| profile.cli_name() == Some(name))
                    .map(|profile| &profile.id)
            }) {
                Some(id) => Source::Grant { id: id.clone() },
                None => Source::External {
                    name: name.to_owned(),
                    config: config_path(path),
                },
            };
            profile.access = Access::Assume {
                source,
                role_arn: get("role_arn").to_owned(),
            };
            profile.account_id = account;
            profile.role = role;
            profile.extra = lines;
            return profile;
        }
    }
    let mechanism = if has("sso_session") || has("sso_start_url") {
        "Identity Center"
    } else if has("role_arn") {
        "AssumeRole"
    } else if has("credential_process") {
        "Proceso externo"
    } else if has("aws_access_key_id") {
        "Claves de acceso"
    } else if has("web_identity_token_file") {
        "Web identity"
    } else {
        "Credenciales locales"
    };
    profile.access = Access::Cli {
        mechanism: mechanism.into(),
    };
    profile.region.clear();
    let arn = parse_role_arn(get("role_arn"));
    profile.account_id = Some(get("sso_account_id"))
        .filter(|account| aws::valid_account(account))
        .map(str::to_owned)
        .or_else(|| arn.as_ref().map(|(account, _)| account.clone()))
        .unwrap_or_default();
    profile.role = Some(get("sso_role_name"))
        .filter(|role| aws::valid_role(role))
        .map(str::to_owned)
        .or_else(|| arn.map(|(_, role)| role))
        .unwrap_or_default();
    profile
}

pub fn kind(profile: &Profile) -> &str {
    match &profile.access {
        Access::Sso => "Identity Center",
        Access::Assume { .. } => "AssumeRole",
        Access::Iam => "IAM web",
        Access::Cli { mechanism } => mechanism,
    }
}

/// Finds the sections of the AWS config that Grant does not own yet and
/// prepares their adoption. Reads only; publishing the result adopts them.
/// `orphans` also adopts sections marked by a catalog this one does not know,
/// as after losing Grant's data; only on request, since another Grant data
/// folder may still own them.
pub fn discover(path: &Path, catalog: &Catalog, orphans: bool) -> Result<Discovery, String> {
    let text = publication::config_text(path)?;
    let config = publication::config(&text);
    let mut next = catalog.clone();
    let mut patches = Vec::new();
    let mut connections = Vec::new();
    let mut skipped = Vec::new();
    let mut skip = |name: String, reason: &str| skipped.push((name, reason.to_owned()));

    let mut sessions: Vec<_> = config.sessions().collect();
    sessions.sort_unstable();
    sessions.dedup();
    for name in sessions {
        let section = format!("sso-session {name}");
        let label = format!("sso-session {name}");
        let (markers, lines) = match config.raw(&section) {
            Ok(Some(raw)) => raw,
            Ok(None) => continue,
            Err(_) => {
                skip(label, "Está repetida en el archivo.");
                continue;
            }
        };
        if markers.iter().any(|id| catalog.connection(id).is_some()) {
            continue;
        }
        if !markers.is_empty() && !orphans {
            skip(label, ORPHAN);
            continue;
        }
        if catalog
            .connections
            .iter()
            .any(|connection| connection.session.eq_ignore_ascii_case(&name))
        {
            skip(label, "Ya hay una conexión con ese nombre de sesión.");
            continue;
        }
        if !aws::valid_name(&name) {
            skip(
                label,
                "El nombre solo admite letras, números, puntos y guiones.",
            );
            continue;
        }
        let Ok(Some(values)) = config.session(&name) else {
            skip(label, "Tiene claves repetidas.");
            continue;
        };
        let url = values
            .get("sso_start_url")
            .filter(|url| aws::valid_start_url(url));
        let region = values
            .get("sso_region")
            .filter(|region| aws::valid_region(region));
        let (Some(url), Some(region), Some(extra)) =
            (url, region, extra(&lines, &["sso_start_url", "sso_region"]))
        else {
            skip(
                label,
                "Necesita una Start URL y una región de AWS comercial válidas.",
            );
            continue;
        };
        let connection = Connection {
            id: crate::catalog::id(),
            name: name.clone(),
            start_url: url.clone(),
            region: region.clone(),
            session: name.clone(),
            extra,
        };
        patches.push(Patch {
            before: Some(Section::orphaned(section, lines, markers)),
            after: Some(Section::session(&connection)),
        });
        next.connections.push(connection);
        connections.push(name);
    }

    let mut names: Vec<_> = config.names().collect();
    names.sort_unstable();
    names.dedup();
    let mut candidates = Vec::new();
    for name in names {
        let (markers, lines) = match config.raw(&publication::profile_section(&name)) {
            Ok(Some(raw)) => raw,
            Ok(None) => continue,
            Err(_) => {
                skip(name, "Está repetida en el archivo.");
                continue;
            }
        };
        if markers.iter().any(|id| catalog.profile(id).is_some()) {
            continue;
        }
        if !markers.is_empty() && !orphans {
            skip(name, ORPHAN);
            continue;
        }
        // Catalog v3 referenced some SSO profiles without owning them.
        let legacy = catalog
            .profiles
            .iter()
            .find(|profile| profile.external_session.is_some() && profile.cli_name == name);
        if legacy.is_none()
            && catalog.profiles.iter().any(|profile| {
                profile
                    .cli_name()
                    .is_some_and(|cli| cli.eq_ignore_ascii_case(&name))
            })
        {
            skip(name, "Tiene el mismo nombre que un perfil de Grant.");
            continue;
        }
        if !adoptable_name(&name) {
            skip(name, "Grant no puede administrar un perfil con ese nombre.");
            continue;
        }
        let Ok(Some(values)) = config.profile(&name) else {
            skip(name, "Tiene claves repetidas.");
            continue;
        };
        let profile = match legacy {
            Some(profile) => Profile {
                external_session: None,
                ..profile.clone()
            },
            None => Profile {
                access: Access::Cli {
                    mechanism: String::new(),
                },
                id: crate::catalog::id(),
                organization: None,
                connection: String::new(),
                alias: name.clone(),
                cli_name: name.clone(),
                account_id: String::new(),
                account_name: String::new(),
                role: String::new(),
                region: String::new(),
                browser: None,
                external_session: None,
                extra: Vec::new(),
            },
        };
        candidates.push(Candidate {
            lines,
            markers,
            values,
            profile,
        });
    }
    let ids: HashMap<_, _> = candidates
        .iter()
        .map(|candidate| {
            (
                candidate.profile.cli_name.clone(),
                candidate.profile.id.clone(),
            )
        })
        .collect();

    // AssumeRole needs a source that resolves once everything is adopted;
    // a profile whose chain does not resolve is kept as an opaque CLI profile.
    let mut opaque = HashSet::new();
    let mut external = HashSet::new();
    loop {
        let mut attempt = next.clone();
        let mut attempt_patches = patches.clone();
        let mut remapped = Vec::new();
        for profile in &mut attempt.profiles {
            if let Access::Assume {
                source: source @ Source::External { .. },
                ..
            } = &mut profile.access
                && let Source::External { name, .. } = &*source
                && let Some(id) = ids.get(name)
                && !external.contains(&profile.id)
            {
                *source = Source::Grant { id: id.clone() };
                remapped.push(profile.id.clone());
            }
        }
        let shaped: Vec<_> = candidates
            .iter()
            .map(|candidate| {
                shape(
                    candidate,
                    &attempt,
                    &ids,
                    path,
                    opaque.contains(&candidate.profile.id),
                )
            })
            .collect();
        for profile in &shaped {
            match attempt.profiles.iter_mut().find(|old| old.id == profile.id) {
                Some(old) => *old = profile.clone(),
                None => attempt.profiles.push(profile.clone()),
            }
        }
        for (candidate, profile) in candidates.iter().zip(&shaped) {
            let after = section(&attempt, profile)?
                .ok_or("Un perfil importado necesita su sección en AWS config.")?;
            attempt_patches.push(Patch {
                before: Some(Section::orphaned(
                    publication::profile_section(&profile.cli_name),
                    candidate.lines.clone(),
                    candidate.markers.clone(),
                )),
                after: Some(after),
            });
        }
        let adopted = publication::preview(&text, &attempt_patches)?;
        let adopted = publication::config(&adopted);
        let broken: Vec<_> = attempt
            .profiles
            .iter()
            .filter(|profile| matches!(profile.access, Access::Assume { .. }))
            .filter(|profile| {
                ids.values().any(|id| *id == profile.id) || remapped.contains(&profile.id)
            })
            .filter(|profile| resolve_origin(path, &adopted, &attempt, profile).is_err())
            .map(|profile| profile.id.clone())
            .collect();
        if broken.is_empty() {
            return Ok(Discovery {
                profiles: shaped
                    .iter()
                    .map(|profile| (profile.cli_name.clone(), kind(profile).to_owned()))
                    .collect(),
                catalog: attempt,
                patches: attempt_patches,
                connections,
                skipped,
            });
        }
        for id in broken {
            if remapped.contains(&id) {
                external.insert(id);
            } else {
                opaque.insert(id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn discover_text(text: &str, catalog: &Catalog) -> Discovery {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config");
        std::fs::write(&path, text).unwrap();
        discover(&path, catalog, false).unwrap()
    }

    fn kinds(found: &Discovery) -> Vec<(&str, &str)> {
        found
            .profiles
            .iter()
            .map(|(name, kind)| (name.as_str(), kind.as_str()))
            .collect()
    }

    #[test]
    fn unmanageable_profiles_stay_opaque_or_are_skipped_with_a_reason() {
        let text = "\
[profile keys]
aws_access_key_id = AKIA
aws_secret_access_key = secret
region = us-east-1
[profile loop]
source_profile = loop
role_arn = arn:aws:iam::012345678901:role/Loop
[profile legacy]
sso_start_url = https://legacy.awsapps.com/start
sso_region = us-east-1
sso_account_id = 111122223333
sso_role_name = Admin
[profile orphan]
sso_session = missing
sso_account_id = 111122223333
sso_role_name = Admin
[profile \"with space\"]
region = us-east-1
[profile dup]
region = us-east-1
[profile dup]
region = us-west-2
[profile foreign]
# Grant someone-else
region = us-east-1
[sso-session broken]
sso_start_url = http://insecure
sso_region = us-east-1
";
        let found = discover_text(text, &Catalog::default());
        assert_eq!(
            kinds(&found),
            [
                ("keys", "Claves de acceso"),
                ("legacy", "Identity Center"),
                ("loop", "AssumeRole"),
                ("orphan", "Identity Center"),
            ]
        );
        assert!(
            found
                .catalog
                .profiles
                .iter()
                .all(|profile| matches!(profile.access, Access::Cli { .. }))
        );
        let legacy = found
            .catalog
            .profiles
            .iter()
            .find(|profile| profile.cli_name == "legacy")
            .unwrap();
        assert_eq!(
            (legacy.account_id.as_str(), legacy.role.as_str()),
            ("111122223333", "Admin")
        );
        let skipped: Vec<_> = found
            .skipped
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(
            skipped,
            ["sso-session broken", "dup", "foreign", "with space"]
        );
        assert!(found.connections.is_empty());
    }

    #[test]
    fn a_legacy_reference_is_adopted_under_its_own_id_and_organization() {
        let text = "\
[sso-session corp]
sso_start_url = https://corp.awsapps.com/start
sso_region = us-east-1
[profile corp-read]
sso_session = corp
sso_account_id = 111122223333
sso_role_name = ReadOnly
";
        let mut catalog = Catalog::default();
        catalog.connections.push(Connection {
            id: "grant-conn".into(),
            name: "Corp".into(),
            start_url: "https://corp.awsapps.com/start".into(),
            region: "us-east-1".into(),
            session: "grant-grant-conn".into(),
            extra: Vec::new(),
        });
        catalog.profiles.push(Profile {
            access: Access::Sso,
            id: "legacy".into(),
            organization: Some("org".into()),
            connection: "grant-conn".into(),
            alias: "Lectura".into(),
            cli_name: "corp-read".into(),
            account_id: "111122223333".into(),
            account_name: "Corp".into(),
            role: "ReadOnly".into(),
            region: String::new(),
            browser: None,
            external_session: Some("corp".into()),
            extra: Vec::new(),
        });
        let found = discover_text(text, &catalog);
        assert_eq!(found.catalog.profiles.len(), 1);
        let profile = &found.catalog.profiles[0];
        let corp = found
            .catalog
            .connections
            .iter()
            .find(|c| c.session == "corp")
            .unwrap();
        assert_eq!(profile.id, "legacy");
        assert_eq!(profile.alias, "Lectura");
        assert_eq!(profile.organization.as_deref(), Some("org"));
        assert_eq!(profile.connection, corp.id);
        assert_eq!(profile.external_session, None);
        assert_eq!(found.patches.len(), 2);
    }

    #[test]
    fn sections_of_a_lost_catalog_are_adopted_only_on_request() {
        let text = "\
[sso-session corp]
# Grant oldsession
sso_start_url = https://corp.awsapps.com/start
sso_region = us-east-1
[profile dev]
# Grant oldprofile
sso_session = corp
sso_account_id = 111122223333
sso_role_name = Admin
";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config");
        std::fs::write(&path, text).unwrap();
        let skipped = discover(&path, &Catalog::default(), false).unwrap();
        assert!(skipped.is_empty());
        assert_eq!(skipped.skipped.len(), 2);

        let found = discover(&path, &Catalog::default(), true).unwrap();
        assert_eq!(found.connections, ["corp"]);
        assert_eq!(kinds(&found), [("dev", "Identity Center")]);
        let adopted = publication::preview(text, &found.patches).unwrap();
        assert!(!adopted.contains("oldsession") && !adopted.contains("oldprofile"));
        for id in [
            &found.catalog.connections[0].id,
            &found.catalog.profiles[0].id,
        ] {
            assert_eq!(adopted.matches(&format!("# Grant {id}")).count(), 1);
        }
        assert_eq!(adopted.matches("# Grant ").count(), 2);
    }
}
