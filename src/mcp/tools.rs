//! The four tools: what agents see in `tools/list` and what each call does.
use std::sync::OnceLock;

use serde_json::{Value, json};

use crate::{
    access,
    aws::{self, Aws, Cli, Login, SessionStatus},
    browser::Launcher,
    catalog::{Access, Catalog, Paths, Profile},
    cli::{self, picker},
    console::{self, Opened},
    federation,
    process::Cancellation,
};

const NAMES: [&str; 4] = ["list_profiles", "start_session", "open_console", "whoami"];

/// What the tools need from the machine, so tests can supply doubles.
pub(crate) struct Tools {
    paths: Paths,
    /// AWS CLI, found the first time a tool needs it.
    aws: OnceLock<Option<Aws>>,
    launcher: Launcher,
}

pub(crate) fn exists(name: &str) -> bool {
    NAMES.contains(&name)
}

fn profile_argument() -> Value {
    json!({
        "type": "string",
        "description": "The profile's CLI name (preferred) or its name in Grant, as list_profiles returns them."
    })
}

fn identity_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "profile": { "type": "string" },
            "cli_name": { "type": "string" },
            "region": { "type": "string" },
            "account": { "type": "string" },
            "arn": { "type": "string" },
            "user_id": { "type": "string" },
            "usage": { "type": "string" },
            "message": { "type": "string" }
        },
        "required": ["profile", "cli_name", "account", "arn", "usage", "message"]
    })
}

pub(crate) fn definitions() -> Value {
    json!([
        {
            "name": "list_profiles",
            "title": "List AWS profiles",
            "description": "Lists the AWS profiles Grant manages, grouped by client organization, with the CLI name to pass as `--profile`, account, role, region and the local state of the Identity Center session (no AWS call). session is one of: active, expired, login_required, managed, unknown, console_only (IAM web: browser console only, no CLI credentials). Use it to find the right profile before any other tool or AWS CLI command.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Optional words to filter by organization, name, CLI name, account or role."
                    }
                }
            },
            "outputSchema": {
                "type": "object",
                "properties": {
                    "profiles": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "organization": { "type": "string" },
                                "name": { "type": "string" },
                                "cli_name": { "type": "string" },
                                "kind": { "type": "string" },
                                "account_id": { "type": "string" },
                                "account_name": { "type": "string" },
                                "role": { "type": "string" },
                                "region": { "type": "string" },
                                "cli": { "type": "boolean" },
                                "session": { "type": "string" }
                            },
                            "required": ["organization", "name", "cli_name", "kind", "cli", "session"]
                        }
                    }
                },
                "required": ["profiles"]
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false }
        },
        {
            "name": "start_session",
            "title": "Start an AWS session",
            "description": "Makes sure a profile can be used from the AWS CLI and proves it: when its Identity Center session is missing or expired, Grant signs in through the user's browser (the user completes it there, which can take a minute), then checks with STS that the identity matches the profile. Returns the identity and how to use the profile. Call it when whoami says a login is needed, or before a task that needs a profile. force signs in again even if the Identity Center session is still valid.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "profile": profile_argument(),
                    "force": {
                        "type": "boolean",
                        "description": "Sign in to Identity Center again even when the session is still valid. Default false."
                    }
                },
                "required": ["profile"]
            },
            "outputSchema": identity_schema(),
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": true }
        },
        {
            "name": "open_console",
            "title": "Open the AWS console",
            "description": "Opens the AWS console in the user's Firefox, signed in with the profile (in its Grant container when the Grant Containers extension is set up). Without url it opens the console home in the profile's region. With url it lands directly on that console page, for example a CloudTrail event, a log group or a resource you found with the CLI. url must be an https page on console.aws.amazon.com or <region>.console.aws.amazon.com. Signs in through the browser first if the session expired.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "profile": profile_argument(),
                    "url": {
                        "type": "string",
                        "description": "Optional AWS console page to open, e.g. https://us-east-1.console.aws.amazon.com/cloudtrailv2/home?region=us-east-1#/events/<event-id>"
                    }
                },
                "required": ["profile"]
            },
            "outputSchema": {
                "type": "object",
                "properties": {
                    "profile": { "type": "string" },
                    "cli_name": { "type": "string" },
                    "opened": { "type": "string", "enum": ["container", "tab"] },
                    "url": { "type": ["string", "null"] },
                    "message": { "type": "string" }
                },
                "required": ["profile", "opened", "message"]
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": true }
        },
        {
            "name": "whoami",
            "title": "Who am I in AWS",
            "description": "Runs `aws sts get-caller-identity` for a profile and returns its account, ARN and user ID. It never opens the browser: if the session is missing or expired it fails and says so, and start_session fixes it. Use this instead of calling sts yourself to check that a profile works before running AWS CLI commands.",
            "inputSchema": {
                "type": "object",
                "properties": { "profile": profile_argument() },
                "required": ["profile"]
            },
            "outputSchema": identity_schema(),
            "annotations": { "readOnlyHint": true, "openWorldHint": true }
        }
    ])
}

fn label(status: SessionStatus) -> &'static str {
    match status {
        SessionStatus::Ready => "active",
        SessionStatus::Missing => "login_required",
        SessionStatus::Expired => "expired",
        SessionStatus::Managed => "managed",
        SessionStatus::Unavailable => "unknown",
    }
}

fn text<'a>(arguments: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(format!("«{key}» debe ser texto.")),
    }
}

fn required<'a>(arguments: &'a Value, key: &str) -> Result<&'a str, String> {
    text(arguments, key)?
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| format!("Falta «{key}». Usa list_profiles para ver los perfiles."))
}

fn reply(result: Result<Value, String>) -> Value {
    match result {
        Ok(structured) => json!({
            "content": [{
                "type": "text",
                "text": serde_json::to_string_pretty(&structured).unwrap_or_default(),
            }],
            "structuredContent": structured,
            "isError": false,
        }),
        Err(message) => json!({
            "content": [{ "type": "text", "text": message }],
            "isError": true,
        }),
    }
}

impl Tools {
    pub(crate) fn detect(paths: Paths) -> Self {
        Self {
            paths,
            aws: OnceLock::new(),
            launcher: Launcher::from_env(),
        }
    }

    #[cfg(test)]
    pub(crate) fn new(paths: Paths, aws: Option<Aws>, launcher: Launcher) -> Self {
        Self {
            paths,
            aws: OnceLock::from(aws),
            launcher,
        }
    }

    fn aws(&self) -> Option<&Aws> {
        self.aws
            .get_or_init(|| {
                Cli::detect(&Cancellation::default())
                    .map(|cli| Aws::new(self.paths.clone(), cli, Launcher::from_env()))
            })
            .as_ref()
    }

    fn need_aws(&self) -> Result<&Aws, String> {
        self.aws().ok_or_else(|| aws::Error::CliMissing.to_string())
    }

    /// Runs one tool. Failures come back as a tool result with `isError`, so
    /// the agent reads the reason and can correct itself.
    pub(crate) fn call(
        &self,
        name: &str,
        arguments: &Value,
        cancel: &Cancellation,
        report: &(dyn Fn(&str) + Sync),
    ) -> Value {
        reply(match name {
            "list_profiles" => self.list_profiles(arguments),
            "start_session" => self.start_session(arguments, cancel, report),
            "open_console" => self.open_console(arguments, cancel, report),
            "whoami" => self.whoami(arguments, cancel),
            _ => Err(format!("No existe la herramienta «{name}».")),
        })
    }

    fn list_profiles(&self, arguments: &Value) -> Result<Value, String> {
        let catalog = cli::load_catalog(&self.paths)?;
        let all: Vec<&Profile> = catalog.profiles.iter().collect();
        let entries = cli::entries(&catalog, &all);
        let shown: Vec<usize> = match text(arguments, "query")?.map(str::trim) {
            None | Some("") => (0..entries.len()).collect(),
            Some(query) => picker::filter(&entries, query),
        };
        let profiles: Vec<Value> = shown
            .into_iter()
            .filter_map(|index| {
                let entry = &entries[index];
                let profile = catalog.profile(&entry.id)?;
                Some(json!({
                    "organization": entry.group,
                    "name": profile.alias,
                    "cli_name": profile.cli_name().unwrap_or_default(),
                    "kind": access::kind(profile),
                    "account_id": profile.account_id,
                    "account_name": profile.account_name,
                    "role": profile.role,
                    "region": profile.region,
                    "cli": !matches!(profile.access, Access::Iam),
                    "session": self.session(&catalog, profile),
                }))
            })
            .collect();
        Ok(json!({ "profiles": profiles }))
    }

    /// The session's local state, read from AWS CLI's cache without calling AWS.
    fn session(&self, catalog: &Catalog, profile: &Profile) -> &'static str {
        match profile.access {
            Access::Iam => "console_only",
            Access::Sso => catalog
                .connection(&profile.connection)
                .map_or("unknown", |connection| {
                    label(aws::session_status(&self.paths, connection))
                }),
            Access::Assume { .. } | Access::Cli { .. } => self
                .aws()
                .and_then(|aws| aws.assume_status(catalog, profile))
                .map_or("unknown", label),
        }
    }

    fn start_session(
        &self,
        arguments: &Value,
        cancel: &Cancellation,
        report: &(dyn Fn(&str) + Sync),
    ) -> Result<Value, String> {
        let force = match arguments.get("force") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(force)) => *force,
            Some(_) => return Err("«force» debe ser true o false.".into()),
        };
        let catalog = cli::load_catalog(&self.paths)?;
        let profile = self.cli_profile(&catalog, required(arguments, "profile")?)?;
        let aws = self.need_aws()?;
        let browser = profile.browser.or(catalog.browser);
        let waiting = waiting(browser, report);
        let login = Login {
            browser,
            cancel,
            waiting: &waiting,
        };
        let identity = aws
            .check(&catalog, profile, force, login)
            .map_err(|error| error.to_string())?;
        Ok(identity_reply(
            profile,
            identity,
            format!(
                "Sesión lista: «{}» funciona en AWS CLI con --profile {}.",
                profile.alias, profile.cli_name
            ),
        ))
    }

    fn whoami(&self, arguments: &Value, cancel: &Cancellation) -> Result<Value, String> {
        let catalog = cli::load_catalog(&self.paths)?;
        let profile = self.cli_profile(&catalog, required(arguments, "profile")?)?;
        let identity = self
            .need_aws()?
            .identity(profile, cancel)
            .map_err(|error| {
                if error.requires_sso_login() {
                    format!(
                        "{error} Llama a start_session con el perfil «{}» para iniciar sesión.",
                        profile.cli_name
                    )
                } else {
                    error.to_string()
                }
            })?;
        Ok(identity_reply(
            profile,
            identity,
            format!("La sesión de «{}» está activa en AWS CLI.", profile.alias),
        ))
    }

    fn open_console(
        &self,
        arguments: &Value,
        cancel: &Cancellation,
        report: &(dyn Fn(&str) + Sync),
    ) -> Result<Value, String> {
        let destination = text(arguments, "url")?
            .filter(|url| !url.trim().is_empty())
            .map(federation::console_destination)
            .transpose()?;
        let catalog = cli::load_catalog(&self.paths)?;
        let profile = cli::find(&catalog, required(arguments, "profile")?)?;
        let browser = profile.browser.or(catalog.browser);
        let waiting = waiting(browser, report);
        let opened = console::open_profile(
            &self.paths,
            self.aws(),
            &profile.id,
            browser,
            &self.launcher,
            cancel,
            destination.as_ref(),
            &waiting,
        )?;
        let mut message = match opened {
            Opened::Container => format!("Firefox abrió «{}» en su contenedor.", profile.alias),
            Opened::Browser => format!("Firefox abrió «{}» en una pestaña normal.", profile.alias),
        };
        let iam = matches!(profile.access, Access::Iam);
        if iam && destination.is_some() {
            message.push_str(
                " Es un acceso IAM web: abre el inicio de sesión de la cuenta y no la página pedida.",
            );
        }
        Ok(json!({
            "profile": profile.alias,
            "cli_name": profile.cli_name().unwrap_or_default(),
            "opened": match opened {
                Opened::Container => "container",
                Opened::Browser => "tab",
            },
            "url": destination.filter(|_| !iam).map(|url| url.to_string()),
            "message": message,
        }))
    }

    /// A profile the AWS CLI can use: IAM web ones only have a console.
    fn cli_profile<'a>(&self, catalog: &'a Catalog, name: &str) -> Result<&'a Profile, String> {
        let profile = cli::find(catalog, name)?;
        if matches!(profile.access, Access::Iam) {
            return Err(format!(
                "«{}» es un acceso IAM web: no tiene sesión para AWS CLI. Usa open_console para abrir su consola.",
                profile.alias
            ));
        }
        Ok(profile)
    }
}

fn waiting<'a>(
    browser: Option<crate::browser::Browser>,
    report: &'a (dyn Fn(&str) + Sync),
) -> impl Fn() + Sync + 'a {
    move || {
        let name = browser.map_or("el navegador", |browser| browser.name());
        report(&format!(
            "Iniciando sesión en {name}… El usuario debe completar el acceso allí."
        ));
    }
}

fn identity_reply(profile: &Profile, identity: aws::Identity, message: String) -> Value {
    json!({
        "profile": profile.alias,
        "cli_name": profile.cli_name,
        "region": profile.region,
        "account": identity.account,
        "arn": identity.arn,
        "user_id": identity.user_id,
        "usage": format!("aws <comando> --profile {}", profile.cli_name),
        "message": message,
    })
}
