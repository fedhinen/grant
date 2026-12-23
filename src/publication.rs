//! Publish a catalog change and its AWS section with a durable, replayable intent.
use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::catalog::{self, Catalog, Connection, Paths, Profile};

#[derive(Clone, Serialize, Deserialize)]
pub struct Section {
    name: String,
    /// The catalog id in the section's `# Grant` marker. Empty describes a
    /// section that is not Grant's yet, as read before adopting it.
    owner: String,
    lines: Vec<String>,
    /// Grant owns the section by its marker and never rewrites its values.
    #[serde(default)]
    opaque: bool,
    /// Ids in the `# Grant` markers of a section that an earlier catalog
    /// owned. Adopting it replaces them with `owner`.
    #[serde(default)]
    orphans: Vec<String>,
}

impl Section {
    pub fn session(connection: &Connection) -> Self {
        let mut lines = vec![
            format!("sso_start_url = {}", connection.start_url),
            format!("sso_region = {}", connection.region),
        ];
        if connection.extra.is_empty() {
            lines.push("sso_registration_scopes = sso:account:access".into());
        } else {
            lines.extend(connection.extra.iter().cloned());
        }
        Self {
            name: format!("sso-session {}", connection.session),
            owner: connection.id.clone(),
            lines,
            opaque: false,
            orphans: Vec::new(),
        }
    }

    /// A section as found in the AWS config, used as the `before` of a patch
    /// that adopts it: unmarked, or with `orphans`, the marker ids of a
    /// catalog this one does not know.
    pub fn orphaned(name: String, lines: Vec<String>, orphans: Vec<String>) -> Self {
        Self {
            name,
            owner: String::new(),
            lines,
            opaque: false,
            orphans,
        }
    }

    /// An adopted profile whose values Grant keeps exactly as they are.
    pub fn opaque(profile: &Profile) -> Self {
        Self {
            name: profile_section(&profile.cli_name),
            owner: profile.id.clone(),
            lines: Vec::new(),
            opaque: true,
            orphans: Vec::new(),
        }
    }

    pub fn profile(profile: &Profile, connection: &Connection) -> Self {
        let mut lines = vec![
            format!("sso_session = {}", connection.session),
            format!("sso_account_id = {}", profile.account_id),
            format!("sso_role_name = {}", profile.role),
        ];
        if !profile.region.is_empty() {
            lines.push(format!("region = {}", profile.region));
        }
        lines.extend(profile.extra.iter().cloned());
        Self {
            name: profile_section(&profile.cli_name),
            owner: profile.id.clone(),
            lines,
            opaque: false,
            orphans: Vec::new(),
        }
    }

    pub fn assume(profile: &Profile, source: &str, role_arn: &str) -> Self {
        let mut lines = vec![
            format!("source_profile = {source}"),
            format!("role_arn = {role_arn}"),
        ];
        if !profile.region.is_empty() {
            lines.push(format!("region = {}", profile.region));
        }
        lines.extend(profile.extra.iter().cloned());
        Self {
            name: profile_section(&profile.cli_name),
            owner: profile.id.clone(),
            lines,
            opaque: false,
            orphans: Vec::new(),
        }
    }

    fn marker(&self) -> String {
        format!("# Grant {}", self.owner)
    }

    fn header(&self) -> String {
        format!("[{}]", self.name)
    }
}

pub fn profile_section(name: &str) -> String {
    if name == "default" {
        "default".into()
    } else {
        format!("profile {name}")
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Patch {
    pub before: Option<Section>,
    pub after: Option<Section>,
}

#[derive(Serialize, Deserialize)]
struct Journal {
    target: PathBuf,
    base: Catalog,
    next: Catalog,
    patches: Vec<Patch>,
}

pub fn publish(
    paths: &Paths,
    base: &Catalog,
    next: &Catalog,
    patches: Vec<Patch>,
) -> Result<(), String> {
    let _catalog = paths.lock()?;
    if pending(paths)? {
        return Err("Hay una publicación pendiente. Reinténtala antes de guardar.".into());
    }
    paths.check_base(base)?;
    let target = target_file(&paths.config)?;
    let _config = config_lock(&target)?;
    let journal = Journal {
        target,
        base: base.clone(),
        next: next.clone(),
        patches,
    };
    let (original, updated) = prepare(&journal, &paths.config, false)?;
    catalog::write_json(&paths.journal(), &journal)
        .map_err(|_| "No se pudo registrar la publicación.".to_string())?;
    finish(paths, &journal, original.as_deref(), &updated)
        .map_err(|error| format!("Publicación pendiente. {error}"))
}

pub fn pending(paths: &Paths) -> Result<bool, String> {
    paths
        .journal()
        .try_exists()
        .map_err(|_| "No se pudo consultar la publicación pendiente.".into())
}

pub fn recover(paths: &Paths) -> Result<(), String> {
    if !pending(paths)? {
        return Ok(());
    }
    let _catalog = paths.lock()?;
    let Some(mut journal) = catalog::read_json::<Journal>(&paths.journal())
        .map_err(|_| "No se pudo leer la publicación pendiente.")?
    else {
        return Ok(());
    };
    if journal.target != target_file(&paths.config)? {
        return Err("Restaura la ruta de AWS config con la que se inició la publicación.".into());
    }
    journal.base = journal.base.migrate()?;
    journal.next = journal.next.migrate()?;
    let current = paths.load()?;
    if current != journal.base && current != journal.next {
        return Err("El catálogo cambió durante una publicación pendiente.".into());
    }
    let _config = config_lock(&journal.target)?;
    let (original, updated) = prepare(&journal, &paths.config, true)?;
    if current == journal.next && original.as_deref() != Some(updated.as_slice()) {
        return Err(
            "Una sección cambió después de guardar el catálogo. Revisa el config de AWS.".into(),
        );
    }
    finish(paths, &journal, original.as_deref(), &updated)
}

fn finish(
    paths: &Paths,
    journal: &Journal,
    original: Option<&[u8]>,
    updated: &[u8],
) -> Result<(), String> {
    if Some(updated) != original {
        catalog::atomic_replace(&journal.target, updated, original)
            .map_err(|_| "No se pudo publicar el config de AWS o el archivo cambió. Revisa la ruta y los permisos.")?;
    } else if catalog::read(&journal.target).ok().flatten().as_deref() != original {
        return Err("El config de AWS cambió durante la publicación. Vuelve a intentar.".into());
    }
    paths.replace(&journal.next)?;
    fs::remove_file(paths.journal()).map_err(|_| "No se pudo cerrar la publicación.")?;
    let _ = catalog::sync_directory(&paths.root);
    Ok(())
}

fn prepare(
    journal: &Journal,
    config: &Path,
    replay: bool,
) -> Result<(Option<Vec<u8>>, Vec<u8>), String> {
    let bytes = catalog::read(&journal.target).map_err(|_| "No se pudo leer el config de AWS.")?;
    let mut content = decode(bytes.as_deref())?.to_string();
    for patch in &journal.patches {
        content = apply(&content, patch, replay)?;
    }
    let config_data = Config::new(&content);
    crate::access::validate_changes(config, &config_data, &journal.base, &journal.next)?;
    Ok((bytes, content.into_bytes()))
}

fn config_lock(path: &Path) -> Result<catalog::FileLock, String> {
    let mut name = path
        .file_name()
        .ok_or("Ruta del config de AWS inválida.")?
        .to_os_string();
    name.push(".grant.lock");
    catalog::lock(&path.with_file_name(name))
        .map_err(|_| "No se pudo reservar el config de AWS para Grant. Revisa los permisos o vuelve a intentar.".into())
}

fn target_file(path: &Path) -> Result<PathBuf, String> {
    if let Ok(target) = path.canonicalize() {
        return Ok(target);
    }
    let dir = path.parent().ok_or("Ruta del config de AWS inválida.")?;
    let name = path.file_name().ok_or("Ruta del config de AWS inválida.")?;
    if path.symlink_metadata().is_ok() {
        return Err("El enlace del config de AWS no tiene un destino accesible.".into());
    }
    fs::create_dir_all(dir).map_err(|_| "No se pudo crear la carpeta del config de AWS.")?;
    Ok(dir
        .canonicalize()
        .map_err(|_| "No se pudo resolver la ruta del config de AWS.")?
        .join(name))
}

fn decode(bytes: Option<&[u8]>) -> Result<&str, String> {
    std::str::from_utf8(bytes.unwrap_or_default())
        .map_err(|_| "El config de AWS debe estar en UTF-8.".into())
}

struct Match<'a> {
    header: &'a str,
    start: usize,
    markers: Vec<(usize, &'a str)>,
    values: Vec<(usize, &'a str)>,
}

fn header(line: &str) -> Option<&str> {
    line.trim()
        .strip_prefix('[')?
        .split_once(']')
        .map(|(header, _)| header)
}

fn marker_id(line: &str) -> &str {
    line.trim().trim_start_matches("# Grant ").trim()
}

fn named_header(header: &str) -> Option<(String, String)> {
    let mut parts = shlex::split(header)?.into_iter();
    let kind = parts.next()?;
    let name = parts.next()?;
    (parts.next().is_none()).then_some((kind, name))
}

fn find<'a>(text: &'a str, name: &str) -> Result<Option<Match<'a>>, String> {
    let mut found = None;
    let mut inside = false;
    for (index, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if let Some(header) = header(line) {
            let normalized = named_header(header).and_then(|(kind, suffix)| {
                matches!(kind.as_str(), "profile" | "sso-session")
                    .then(|| format!("{kind} {suffix}"))
            });
            let normalized = normalized.as_deref().unwrap_or(header);
            inside = normalized.eq_ignore_ascii_case(name)
                || (name == "default" && normalized.eq_ignore_ascii_case("profile default"));
            if inside {
                if found.is_some() {
                    return Err(conflict(name));
                }
                found = Some(Match {
                    header: raw_line,
                    start: index,
                    markers: Vec::new(),
                    values: Vec::new(),
                });
            }
        } else if inside && let Some(found) = &mut found {
            if line.starts_with("# Grant ") {
                found.markers.push((index, raw_line));
            } else if !line.is_empty() && !line.starts_with(['#', ';']) {
                found.values.push((index, raw_line));
            }
        }
    }
    Ok(found)
}

fn matches(found: &Match<'_>, section: &Section) -> bool {
    let values = || {
        found
            .values
            .iter()
            .map(|(_, line)| *line)
            .eq(section.lines.iter().map(String::as_str))
    };
    if section.owner.is_empty() {
        // Not Grant's yet: any header spelling, the orphan markers (none for
        // a plain section), the values as read.
        return found
            .markers
            .iter()
            .map(|(_, line)| marker_id(line))
            .eq(section.orphans.iter().map(String::as_str))
            && values();
    }
    found.header == section.header()
        && found
            .markers
            .iter()
            .map(|(_, line)| *line)
            .eq([section.marker().as_str()])
        && (section.opaque || values())
}

/// Rewrites an unmarked section as Grant's: canonical header, marker, and the
/// section's values unless it is opaque. Comments and blank lines stay.
fn adopt(text: &str, found: &Match<'_>, after: &Section, newline: &str) -> String {
    // Orphan markers go with the values, so the new marker is the only one.
    let values: std::collections::HashSet<_> = found
        .values
        .iter()
        .chain(&found.markers)
        .map(|(index, _)| *index)
        .collect();
    let mut updated = String::new();
    for (index, line) in text.split_inclusive('\n').enumerate() {
        if index == found.start {
            for value in [after.header(), after.marker()]
                .iter()
                .chain(if after.opaque {
                    &[][..]
                } else {
                    &after.lines[..]
                })
            {
                updated.push_str(value);
                updated.push_str(newline);
            }
        } else if !values.contains(&index)
            || (after.opaque && !found.markers.iter().any(|(marker, _)| *marker == index))
        {
            updated.push_str(line);
        }
    }
    updated
}

fn conflict(name: &str) -> String {
    format!("La sección [{name}] ya existe o cambió fuera de Grant. Revisa el config de AWS.")
}

fn apply(text: &str, patch: &Patch, replay: bool) -> Result<String, String> {
    let Some(after) = &patch.after else {
        let before = patch.before.as_ref().ok_or("Publicación sin sección.")?;
        let Some(found) = find(text, &before.name)? else {
            return if replay {
                Ok(text.into())
            } else {
                Err(conflict(&before.name))
            };
        };
        if !matches(&found, before) {
            return Err(conflict(&before.name));
        }
        let mut removed = std::collections::HashSet::from([found.start]);
        removed.extend(found.markers.iter().map(|(index, _)| *index));
        removed.extend(found.values.iter().map(|(index, _)| *index));
        return Ok(text
            .split_inclusive('\n')
            .enumerate()
            .filter(|(index, _)| !removed.contains(index))
            .map(|(_, line)| line)
            .collect());
    };
    let found = find(text, &after.name)?;
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    if let Some(before) = patch
        .before
        .as_ref()
        .filter(|before| before.owner.is_empty())
    {
        let found = found.ok_or_else(|| conflict(&after.name))?;
        if matches(&found, after) {
            return Ok(text.into());
        }
        if before.name != after.name || !matches(&found, before) {
            return Err(conflict(&after.name));
        }
        return Ok(adopt(text, &found, after, newline));
    }
    let Some(found) = found else {
        if patch.before.is_some() {
            return Err(conflict(&after.name));
        }
        let mut updated = text.to_string();
        if !text.is_empty() {
            if !text.ends_with('\n') {
                updated.push_str(newline);
            }
            updated.push_str(newline);
        }
        updated.push_str(&after.header());
        updated.push_str(newline);
        updated.push_str(&after.marker());
        updated.push_str(newline);
        updated.push_str(&after.lines.join(newline));
        updated.push_str(newline);
        return Ok(updated);
    };
    if (replay
        || patch
            .before
            .as_ref()
            .is_some_and(|before| matches(&found, before)))
        && matches(&found, after)
    {
        return Ok(text.to_string());
    }
    if !patch
        .before
        .as_ref()
        .is_some_and(|before| matches(&found, before))
    {
        return Err(conflict(&after.name));
    }
    let mut updated = String::new();
    let mut rows = found.values.iter().peekable();
    let mut changes = after.lines.iter();
    for (index, line) in text.split_inclusive('\n').enumerate() {
        if rows.peek().is_some_and(|(row, _)| *row == index) {
            rows.next();
            if let Some(value) = changes.next() {
                updated.push_str(value);
                updated.push_str(
                    line.strip_suffix("\r\n")
                        .map_or(if line.ends_with('\n') { "\n" } else { "" }, |_| "\r\n"),
                );
            }
            if rows.peek().is_none() {
                for value in changes.by_ref() {
                    if !updated.ends_with('\n') {
                        updated.push_str(newline);
                    }
                    updated.push_str(value);
                    updated.push_str(newline);
                }
            }
        } else {
            updated.push_str(line);
        }
    }
    Ok(updated)
}

/// Owners named by a section's `# Grant` markers, and its value lines.
pub type Raw = (Vec<String>, Vec<String>);

pub struct Config<'a>(&'a str);

impl<'a> Config<'a> {
    fn new(text: &'a str) -> Self {
        Self(text)
    }

    pub fn names(&self) -> impl Iterator<Item = String> + '_ {
        self.0.lines().filter_map(header).filter_map(|header| {
            if header == "default" {
                return Some(header.into());
            }
            let (kind, name) = named_header(header)?;
            (kind == "profile").then_some(name)
        })
    }

    /// Names of the `[sso-session …]` sections, in file order.
    pub fn sessions(&self) -> impl Iterator<Item = String> + '_ {
        self.0.lines().filter_map(header).filter_map(|header| {
            let (kind, name) = named_header(header)?;
            (kind == "sso-session").then_some(name)
        })
    }

    /// The owners in a section's `# Grant` markers and its value lines as
    /// written, or `None` when the section is missing.
    pub fn raw(&self, section: &str) -> Result<Option<Raw>, String> {
        Ok(find(self.0, section)?.map(|found| {
            (
                found
                    .markers
                    .iter()
                    .map(|(_, line)| marker_id(line).to_owned())
                    .collect(),
                found
                    .values
                    .iter()
                    .map(|(_, line)| (*line).to_owned())
                    .collect(),
            )
        }))
    }

    /// Named values of an `[sso-session …]` section.
    pub fn session(
        &self,
        name: &str,
    ) -> Result<Option<std::collections::HashMap<String, String>>, String> {
        self.values(&format!("sso-session {name}"))
    }

    pub fn owns(&self, section: &Section) -> Result<(), String> {
        if find(self.0, &section.name)?.is_some_and(|found| matches(&found, section)) {
            Ok(())
        } else {
            Err(conflict(&section.name))
        }
    }

    pub fn profile(
        &self,
        name: &str,
    ) -> Result<Option<std::collections::HashMap<String, String>>, String> {
        // AWS profile references are case-sensitive even though publication reserves
        // case variants to avoid creating ambiguous names.
        if !self.names().any(|candidate| candidate == name) {
            return Ok(None);
        }
        self.values(&profile_section(name))
    }

    fn values(
        &self,
        section: &str,
    ) -> Result<Option<std::collections::HashMap<String, String>>, String> {
        let Some(found) = find(self.0, section)? else {
            return Ok(None);
        };
        let mut values = std::collections::HashMap::new();
        for (_, line) in found.values {
            if let Some((key, value)) = line.split_once(['=', ':']) {
                let key = key.trim().to_ascii_lowercase();
                if values.insert(key, value.trim().into()).is_some() {
                    return Err(conflict(section));
                }
            }
        }
        Ok(Some(values))
    }
}

pub fn config_text(path: &Path) -> Result<String, String> {
    let bytes = catalog::read(path).map_err(|_| "No se pudo leer el config de AWS.")?;
    Ok(decode(bytes.as_deref())?.to_owned())
}

pub fn config(text: &str) -> Config<'_> {
    Config::new(text)
}

/// The config text after applying patches, without writing anything.
pub fn preview(text: &str, patches: &[Patch]) -> Result<String, String> {
    patches
        .iter()
        .try_fold(text.to_owned(), |text, patch| apply(&text, patch, false))
}

pub fn ensure_owned(path: &Path, section: &Section) -> Result<(), String> {
    Config::new(&config_text(path)?).owns(section)
}

pub fn read_values(
    path: &Path,
    section: &str,
) -> Result<std::collections::HashMap<String, String>, String> {
    Config::new(&config_text(path)?)
        .values(section)?
        .ok_or_else(|| format!("Falta [{section}] en el config de AWS."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Profile;

    fn session() -> Section {
        Section::session(&Connection {
            id: "id".into(),
            name: "test".into(),
            session: "grant-id".into(),
            start_url: "https://fixture.awsapps.com/start".into(),
            region: "us-west-2".into(),
            extra: Vec::new(),
        })
    }

    fn paths(directory: &Path) -> Paths {
        Paths {
            root: directory.join("catalog"),
            config: directory.join("config"),
            home: directory.into(),
        }
    }

    fn intent(paths: &Paths) -> Journal {
        let base = Catalog::default();
        let mut next = base.clone();
        next.onboarded = true;
        Journal {
            target: paths.config.canonicalize().unwrap(),
            base,
            next,
            patches: vec![Patch {
                before: None,
                after: Some(session()),
            }],
        }
    }

    fn adopted() -> (Section, Section) {
        let lines = vec![
            "sso_region = us-west-2".to_string(),
            "sso_start_url = https://fixture.awsapps.com/start".into(),
        ];
        let before = Section::orphaned("sso-session grant-id".into(), lines, Vec::new());
        let mut after = session();
        after.lines.truncate(2);
        after.lines.push("x = 1".into());
        (before, after)
    }

    #[test]
    fn adopting_marks_the_section_and_keeps_comments_and_other_sections() {
        let (before, after) = adopted();
        let text = "[default]\nregion = us-east-1\n[sso-session   \"grant-id\"]\nsso_region = us-west-2\n# nota\nsso_start_url = https://fixture.awsapps.com/start\n\n[profile b]\nregion = eu-west-1";
        let patch = Patch {
            before: Some(before.clone()),
            after: Some(after.clone()),
        };
        let result = apply(text, &patch, false).unwrap();
        assert_eq!(
            result,
            "[default]\nregion = us-east-1\n[sso-session grant-id]\n# Grant id\nsso_start_url = https://fixture.awsapps.com/start\nsso_region = us-west-2\nx = 1\n# nota\n\n[profile b]\nregion = eu-west-1"
        );
        assert!(Config::new(&result).owns(&after).is_ok());
        // Replaying the adoption leaves the file as it is.
        assert_eq!(apply(&result, &patch, true).unwrap(), result);
        // A changed or already marked section is not adopted.
        let changed = text.replace("us-west-2", "us-east-2");
        assert!(apply(&changed, &patch, false).is_err());
        let marked = text.replace(
            "sso_region = us-west-2",
            "# Grant otro\nsso_region = us-west-2",
        );
        assert!(apply(&marked, &patch, false).is_err());
    }

    #[test]
    fn opaque_sections_are_owned_by_marker_and_deleted_whole() {
        let profile = Profile {
            access: catalog::Access::Cli {
                mechanism: "Claves de acceso".into(),
            },
            id: "p1".into(),
            organization: None,
            connection: String::new(),
            alias: "keys".into(),
            cli_name: "keys".into(),
            account_id: String::new(),
            account_name: String::new(),
            role: String::new(),
            region: String::new(),
            browser: None,
            external_session: None,
            extra: Vec::new(),
        };
        let values = vec![
            "aws_access_key_id = A".to_string(),
            "aws_secret_access_key = B".into(),
        ];
        let opaque = Section::opaque(&profile);
        let text = "[profile keys]\r\naws_access_key_id = A\r\naws_secret_access_key = B\r\n[profile x]\r\nregion = us-east-1\r\n";
        let result = apply(
            text,
            &Patch {
                before: Some(Section::orphaned("profile keys".into(), values, Vec::new())),
                after: Some(opaque.clone()),
            },
            false,
        )
        .unwrap();
        assert_eq!(
            result,
            text.replace("[profile keys]\r\n", "[profile keys]\r\n# Grant p1\r\n")
        );
        // Rotating the keys from the terminal keeps the section Grant's.
        let rotated = result.replace("= B", "= C");
        assert!(Config::new(&rotated).owns(&opaque).is_ok());
        let deleted = apply(
            &rotated,
            &Patch {
                before: Some(opaque),
                after: None,
            },
            false,
        )
        .unwrap();
        assert_eq!(deleted, "[profile x]\r\nregion = us-east-1\r\n");
    }

    #[test]
    fn preexisting_managed_looking_section_is_never_claimed() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        let existing = apply(
            "# tercero\n",
            &Patch {
                before: None,
                after: Some(session()),
            },
            false,
        )
        .unwrap();
        fs::write(&paths.config, &existing).unwrap();
        let journal = intent(&paths);
        assert!(publish(&paths, &journal.base, &journal.next, journal.patches).is_err());
        assert_eq!(fs::read_to_string(&paths.config).unwrap(), existing);
        assert!(!pending(&paths).unwrap());
    }

    #[test]
    fn third_party_changes_and_quoted_aliases_are_detected() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        let old = "# comentario\n[sso-session   \"grant\"-id]\nsso_region = us-east-1\n";
        fs::write(&paths.config, old).unwrap();
        let journal = intent(&paths);
        assert!(publish(&paths, &journal.base, &journal.next, journal.patches).is_err());
        assert_eq!(fs::read_to_string(&paths.config).unwrap(), old);

        let before = session();
        let patch = Patch {
            before: Some(before.clone()),
            after: Some(before.clone()),
        };
        let changed = format!(
            "{}\n{}\n{}\nextra = manual\n",
            before.header(),
            before.marker(),
            before.lines.join("\n")
        );
        assert!(apply(&changed, &patch, false).is_err());
    }

    #[test]
    fn restart_recovers_after_journal_or_aws_rename_without_replacing_external_bytes() {
        for aws_already_written in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let paths = paths(dir.path());
            let unrelated = "# sin tocar\r\n[profile tercero]\r\nregion = us-east-1\r\n";
            fs::write(&paths.config, unrelated).unwrap();
            let journal = intent(&paths);
            fs::create_dir(&paths.root).unwrap();
            catalog::write_json(&paths.journal(), &journal).unwrap();
            if aws_already_written {
                let bytes = prepare(&journal, &paths.config, false).unwrap().1;
                fs::write(&paths.config, bytes).unwrap();
            }
            assert_eq!(paths.load().unwrap(), journal.base);
            recover(&paths).unwrap();
            recover(&paths).unwrap();
            assert_eq!(paths.load().unwrap(), journal.next);
            let config = fs::read_to_string(&paths.config).unwrap();
            assert!(config.starts_with(unrelated));
            assert_eq!(config.matches("[sso-session grant-id]").count(), 1);
            assert!(!pending(&paths).unwrap());
        }
    }

    #[test]
    fn pending_publication_stays_recoverable_after_an_editor_changes_its_section() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        fs::write(&paths.config, "").unwrap();
        let journal = intent(&paths);
        fs::create_dir(&paths.root).unwrap();
        catalog::write_json(&paths.journal(), &journal).unwrap();
        let (_, intended) = prepare(&journal, &paths.config, false).unwrap();
        let modified = String::from_utf8(intended.clone())
            .unwrap()
            .replace("us-west-2", "us-east-1");
        fs::write(&paths.config, &modified).unwrap();

        assert!(recover(&paths).is_err());
        assert!(pending(&paths).unwrap());
        assert_eq!(paths.load().unwrap(), journal.base);
        assert_eq!(fs::read_to_string(&paths.config).unwrap(), modified);
        fs::write(&paths.config, &intended).unwrap();
        recover(&paths).unwrap();
        assert_eq!(paths.load().unwrap(), journal.next);
    }

    #[test]
    fn edits_preserve_unrelated_lines_and_inline_section_comments() {
        let previous = session();
        let mut desired = previous.clone();
        desired.lines[1] = "sso_region = us-east-2".into();
        let text = "# externo\r\n[sso-session grant-id]\r\n# Grant id\r\nsso_start_url = https://fixture.awsapps.com/start\r\n# comentario\r\nsso_region = us-west-2\r\nsso_registration_scopes = sso:account:access\r\n\r\n[default]\r\nregion = us-east-1";
        let result = apply(
            text,
            &Patch {
                before: Some(previous),
                after: Some(desired),
            },
            false,
        )
        .unwrap();
        assert_eq!(result, text.replace("us-west-2", "us-east-2"));
    }
}
