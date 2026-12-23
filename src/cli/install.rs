//! Installs the `grant` shell function that Ajustes offers.
//!
//! Grant owns a shim that runs this executable in CLI mode and one script per
//! shell. The user's rc files only get a marked block that sources the script,
//! so reinstalling or moving the app never rewrites them again.
use std::{
    env, fs,
    io::{self, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use super::shell::Shell;
use crate::{
    catalog::{self, Paths},
    process::{self, Cancellation},
};

pub(crate) const START: &str = "# >>> grant >>>";
pub(crate) const END: &str = "# <<< grant <<<";
const OWNED: &str = "# Generado por Grant. Se reemplaza al reinstalar la CLI desde Ajustes.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Missing,
    Installed,
    /// Installed for another copy of Grant or by an older version.
    Outdated,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    pub shells: Vec<Shell>,
}

/// Where the integration lives for one user.
#[derive(Clone, Debug)]
pub struct Layout {
    pub home: PathBuf,
    /// Grant's own folder for the shim and the shell scripts.
    pub root: PathBuf,
    pub zdotdir: Option<PathBuf>,
    pub config_home: PathBuf,
    /// The basename of `$SHELL`, used to create a missing rc file.
    pub login_shell: Option<String>,
    pub executable: PathBuf,
}

impl Layout {
    pub fn resolve(paths: &Paths) -> Result<Self, String> {
        let executable = env::current_exe()
            .and_then(|path| path.canonicalize())
            .map_err(|_| "No se pudo ubicar el ejecutable de Grant.".to_string())?;
        let absolute = |name: &str| {
            env::var_os(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        Ok(Self {
            home: paths.home.clone(),
            root: paths.root.join("cli"),
            zdotdir: absolute("ZDOTDIR").or_else(|| zdotdir_from_zsh(&paths.home)),
            config_home: absolute("XDG_CONFIG_HOME").unwrap_or_else(|| paths.home.join(".config")),
            login_shell: env::var("SHELL").ok().and_then(|shell| {
                Path::new(&shell)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(str::to_owned)
            }),
            executable,
        })
    }

    pub fn shim(&self) -> PathBuf {
        self.root.join("grant")
    }

    fn script(&self, shell: Shell) -> PathBuf {
        match shell {
            Shell::Zsh | Shell::Bash => self.root.join(format!("grant.{}", shell.name())),
            Shell::Fish => self.config_home.join("fish/functions/grant.fish"),
        }
    }

    pub fn zshrc(&self) -> PathBuf {
        self.zdotdir.as_ref().unwrap_or(&self.home).join(".zshrc")
    }

    fn bash_files(&self) -> [PathBuf; 2] {
        [self.home.join(".bashrc"), self.home.join(".bash_profile")]
    }

    fn login_is(&self, shell: Shell) -> bool {
        self.login_shell.as_deref() == Some(shell.name())
    }

    /// The rc files that source each POSIX shell's script.
    fn rc_files(&self, shell: Shell) -> Vec<PathBuf> {
        match shell {
            Shell::Zsh => vec![self.zshrc()],
            Shell::Bash => self.bash_files().into(),
            Shell::Fish => Vec::new(),
        }
    }

    /// The shells to configure now: zsh always (the macOS default), bash
    /// where its rc files exist and fish where it is set up.
    fn targets(&self) -> Vec<(Shell, Vec<PathBuf>)> {
        let mut targets = vec![(Shell::Zsh, vec![self.zshrc()])];
        let bash: Vec<PathBuf> = self
            .bash_files()
            .into_iter()
            .filter(|path| path.symlink_metadata().is_ok())
            .collect();
        if !bash.is_empty() {
            targets.push((Shell::Bash, bash));
        } else if self.login_is(Shell::Bash) {
            targets.push((Shell::Bash, vec![self.home.join(".bash_profile")]));
        }
        if self.config_home.join("fish").is_dir() || self.login_is(Shell::Fish) {
            targets.push((Shell::Fish, Vec::new()));
        }
        targets
    }

    fn shim_text(&self) -> String {
        format!(
            "#!/bin/sh\n{OWNED}\nexec {} --cli \"$@\"\n",
            Shell::Bash.quote(&self.executable.to_string_lossy())
        )
    }

    fn script_text(&self, shell: Shell) -> String {
        let shim = shell.quote(&self.shim().to_string_lossy());
        match shell {
            Shell::Zsh | Shell::Bash => format!(
                "{OWNED}\n\
                 grant() {{\n\
                 \x20   local __grant_out\n\
                 \x20   __grant_out=\"$(command {shim} --shell {name} \"$@\")\" || return $?\n\
                 \x20   if [ -n \"$__grant_out\" ]; then\n\
                 \x20       eval \"$__grant_out\"\n\
                 \x20   fi\n\
                 }}\n",
                name = shell.name()
            ),
            Shell::Fish => format!(
                "{OWNED}\n\
                 function grant --description 'Accesos de AWS con Grant'\n\
                 \x20   set -l __grant_out (command {shim} --shell fish $argv)\n\
                 \x20   or return $status\n\
                 \x20   if test (count $__grant_out) -gt 0\n\
                 \x20       string join \\n -- $__grant_out | source\n\
                 \x20   end\n\
                 end\n"
            ),
        }
    }

    fn block(&self, shell: Shell) -> String {
        let script = shell.quote(&self.script(shell).to_string_lossy());
        format!(
            "{START}\n# Carga la función `grant`. Se quita desde Ajustes de Grant.\nif [ -f {script} ]; then . {script}; fi\n{END}\n"
        )
    }
}

/// Opened from the Dock, Grant does not inherit `ZDOTDIR`; users set it in
/// `~/.zshenv`, which a non-interactive zsh reads, so ask zsh for it.
pub(crate) fn zdotdir_from_zsh(home: &Path) -> Option<PathBuf> {
    let mut command = Command::new("/bin/zsh");
    // The marker skips anything .zshenv itself prints.
    command
        .args(["-c", "printf '\\n__GRANT__%s' \"${ZDOTDIR:-$HOME}\""])
        .env("HOME", home)
        .env_remove("ZDOTDIR");
    let output = process::run(
        command,
        None,
        Duration::from_secs(2),
        &Cancellation::default(),
        |_, _| Ok(()),
    )
    .ok()?;
    let stdout = String::from_utf8(output.stdout).ok()?;
    let path = PathBuf::from(stdout.rsplit_once("__GRANT__")?.1);
    (output.success && path.is_absolute() && path != home).then_some(path)
}

pub fn status(layout: &Layout) -> Status {
    let mut shells = Vec::new();
    let mut current = read_text(&layout.shim()).as_deref() == Some(&layout.shim_text());
    for shell in Shell::ALL {
        let script = read_text(&layout.script(shell));
        let configured = match shell {
            Shell::Fish => script
                .as_deref()
                .is_some_and(|text| text.starts_with(OWNED)),
            _ => layout.rc_files(shell).iter().any(|path| {
                read_text(path).is_some_and(|text| text.lines().any(|line| line == START))
            }),
        };
        if configured {
            shells.push(shell);
            current &= script.as_deref() == Some(&layout.script_text(shell));
        }
    }
    let state = match (shells.is_empty(), layout.shim().exists(), current) {
        (true, false, _) => State::Missing,
        (false, _, true) => State::Installed,
        _ => State::Outdated,
    };
    Status { state, shells }
}

pub fn install(layout: &Layout) -> Result<Status, String> {
    write_owned(&layout.shim(), &layout.shim_text(), 0o755)?;
    for (shell, rc_files) in layout.targets() {
        write_owned(&layout.script(shell), &layout.script_text(shell), 0o644)?;
        for rc in rc_files {
            edit_rc(&rc, |text| {
                let mut text = strip_block(text)?;
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(&layout.block(shell));
                Ok(text)
            })?;
        }
    }
    Ok(status(layout))
}

pub fn uninstall(layout: &Layout) -> Result<Status, String> {
    // Older versions wrote to ~/.zshrc even under ZDOTDIR.
    let legacy = Some(layout.home.join(".zshrc")).filter(|path| *path != layout.zshrc());
    for shell in Shell::ALL {
        let legacy = legacy.clone().filter(|_| shell == Shell::Zsh);
        for rc in layout.rc_files(shell).into_iter().chain(legacy) {
            if rc.symlink_metadata().is_ok() {
                edit_rc(&rc, strip_block)?;
            }
        }
        let script = layout.script(shell);
        if read_text(&script).is_some_and(|text| text.starts_with(OWNED)) {
            remove(&script)?;
        }
    }
    remove(&layout.shim())?;
    let _ = fs::remove_dir(&layout.root);
    Ok(status(layout))
}

pub(crate) fn read_text(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

pub(crate) fn remove(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(format!(
            "No se pudo quitar {}. Revisa sus permisos.",
            path.display()
        )),
        _ => Ok(()),
    }
}

/// Writes a file Grant owns through a staged copy, so a shell reading it
/// never sees half of it.
pub(crate) fn write_owned(path: &Path, text: &str, mode: u32) -> Result<(), String> {
    let error = |_| format!("No se pudo escribir {}.", path.display());
    let directory = path.parent().ok_or_else(|| error(()))?;
    fs::create_dir_all(directory).map_err(|_| error(()))?;
    let mut staged = tempfile::NamedTempFile::new_in(directory).map_err(|_| error(()))?;
    staged.write_all(text.as_bytes()).map_err(|_| error(()))?;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(mode))
        .map_err(|_| error(()))?;
    staged.persist(path).map_err(|_| error(()))?;
    Ok(())
}

/// Rewrites one rc file in place, following a symlink to the file it names
/// (dotfile managers link them) and keeping its owner and permissions.
pub(crate) fn edit_rc(
    path: &Path,
    edit: impl FnOnce(&str) -> Result<String, String>,
) -> Result<(), String> {
    let target = match path.canonicalize() {
        Ok(target) => target,
        Err(_) if path.symlink_metadata().is_ok() => {
            return Err(format!(
                "El enlace {} no tiene un destino accesible.",
                path.display()
            ));
        }
        Err(_) => {
            let directory = path.parent().ok_or("Ruta de shell inválida.")?;
            fs::create_dir_all(directory)
                .map_err(|_| format!("No se pudo crear {}.", directory.display()))?;
            path.to_path_buf()
        }
    };
    let previous =
        catalog::read(&target).map_err(|_| format!("No se pudo leer {}.", path.display()))?;
    let text = std::str::from_utf8(previous.as_deref().unwrap_or_default())
        .map_err(|_| format!("{} no es texto UTF-8.", path.display()))?;
    let next = edit(text)?;
    if next.as_bytes() == previous.as_deref().unwrap_or_default() {
        return Ok(());
    }
    catalog::atomic_replace(&target, next.as_bytes(), previous.as_deref()).map_err(|_| {
        format!(
            "No se pudo actualizar {}. Revisa sus permisos.",
            path.display()
        )
    })
}

/// Removes every Grant block, leaving the rest of the file byte for byte.
pub(crate) fn strip_block(text: &str) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut inside = false;
    for line in text.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']);
        match (inside, bare) {
            (false, START) => inside = true,
            (true, END) => inside = false,
            (true, START) => break,
            (true, _) => {}
            (false, _) => out.push_str(line),
        }
    }
    if inside {
        return Err(format!(
            "Un bloque de Grant quedó sin cerrar. Quita las líneas entre «{START}» y «{END}» y vuelve a intentar."
        ));
    }
    Ok(out)
}
