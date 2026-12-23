mod view;

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use gpui::{
    App, AppContext, ClipboardItem, Context, Entity, FocusHandle, Image, KeyBinding,
    ScrollStrategy, Subscription, UniformListScrollHandle, Window, actions,
};

use crate::{
    access::{self, Discovery, SourceChoice},
    aws::{self, Account, Aws, Cli, Login, Role, SessionStatus},
    browser::{Browser, Launcher},
    catalog::{self, Access, Catalog, Connection, Organization, Paths, Profile, Source},
    cli::install::{self, Layout},
    input::Input,
    mcp::install::{self as agents, Agent},
    process::Cancellation,
    publication::{self, Patch, Section},
};

actions!(
    grant,
    [
        NextControl,
        PreviousControl,
        CancelOperation,
        Quit,
        FocusSearch,
        NewProfile,
        RunFirstMatch
    ]
);

const LOADING_ROLES: &str = "Cargando roles de la cuenta…";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", NextControl, None),
        KeyBinding::new("shift-tab", PreviousControl, None),
        KeyBinding::new("escape", CancelOperation, None),
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-k", FocusSearch, None),
        KeyBinding::new("cmd-f", FocusSearch, None),
        KeyBinding::new("cmd-n", NewProfile, None),
        KeyBinding::new("enter", RunFirstMatch, Some("search")),
    ]);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Setup,
    Profiles,
    Connections,
    Settings,
    Organization,
    NewConnection,
    Profile,
}

/// Which group of profiles the Profiles page shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Scope {
    #[default]
    Unsorted,
    Org(String),
}

impl Scope {
    fn id(&self) -> Option<&str> {
        match self {
            Self::Unsorted => None,
            Self::Org(id) => Some(id),
        }
    }
}

struct Busy {
    label: &'static str,
    cancel: Option<Cancellation>,
    waiting: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ProfileType {
    #[default]
    Sso,
    Iam,
    Assume,
}

#[derive(Default)]
struct Draft {
    original: Option<String>,
    color: u32,
    custom_color: bool,
    connection: Option<String>,
    organization: Option<String>,
    back_to_profile: bool,
    picking_connection: bool,
    connection_scroll: UniformListScrollHandle,
    accounts: Option<Vec<Account>>,
    account: Option<Account>,
    account_scroll: UniformListScrollHandle,
    roles: Option<Vec<Role>>,
    role: Option<String>,
    role_scroll: UniformListScrollHandle,
    suggested_name: String,
    browser: Option<Browser>,
    reference: bool,
    profile_type: ProfileType,
    source: Option<Source>,
    sources: Vec<SourceChoice>,
    advanced: bool,
}

pub struct Grant {
    focus: FocusHandle,
    menu_focus: FocusHandle,
    paths: Option<Paths>,
    catalog: Catalog,
    cli: Option<Cli>,
    aws: Option<Aws>,
    browsers: Vec<Browser>,
    browser_icons: HashMap<Browser, Arc<Image>>,
    launcher: Launcher,
    /// Whether the `grant` command is installed for the terminal.
    terminal: Option<install::Status>,
    /// Resolved off the UI thread: it may run the user's zsh.
    terminal_layout: Option<Layout>,
    /// Whether each coding agent runs Grant's MCP server.
    agents: Vec<agents::Status>,
    page: Page,
    scope: Scope,
    search: Entity<Input>,
    _search_observer: Subscription,
    /// What onboarding will import from the AWS config.
    found: Option<Result<Discovery, String>>,
    moving: bool,
    icons: view::Icons,
    flashed: Option<String>,
    fields: HashMap<&'static str, Entity<Input>>,
    field_observers: Vec<Subscription>,
    draft: Draft,
    menu: Option<String>,
    status: HashMap<String, SessionStatus>,
    busy: Option<Busy>,
    notice: Option<Result<String, String>>,
    pending: bool,
    loaded: bool,
    closing: bool,
}

impl Drop for Grant {
    fn drop(&mut self) {
        if let Some(cancel) = self.busy.as_ref().and_then(|busy| busy.cancel.as_ref()) {
            cancel.cancel();
        }
    }
}

impl Grant {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let search = cx.new(|cx| {
            Input::new("", "Buscar en todas las organizaciones", cx).with_context("search")
        });
        let search_observer = cx.observe(&search, |_, _, cx| cx.notify());
        let mut grant = Self {
            focus,
            menu_focus: cx.focus_handle().tab_stop(true),
            paths: None,
            catalog: Catalog::default(),
            cli: None,
            aws: None,
            browsers: Vec::new(),
            browser_icons: HashMap::new(),
            launcher: Launcher::from_env(),
            terminal: None,
            terminal_layout: None,
            agents: Vec::new(),
            page: Page::Setup,
            scope: Scope::Unsorted,
            search,
            _search_observer: search_observer,
            found: None,
            moving: false,
            icons: view::Icons::new(),
            flashed: None,
            fields: HashMap::new(),
            field_observers: Vec::new(),
            draft: Draft::default(),
            menu: None,
            status: HashMap::new(),
            busy: None,
            notice: None,
            pending: false,
            loaded: false,
            closing: false,
        };
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            weak.update(cx, |this, cx| this.request_close(cx))
                .unwrap_or(true)
        });
        cx.on_app_quit(|this, cx| {
            let finished = this.busy.as_ref().map(|busy| {
                if let Some(cancel) = &busy.cancel {
                    cancel.cancel();
                }
                busy.finished.clone()
            });
            let executor = cx.background_executor().clone();
            async move {
                if let Some(finished) = finished {
                    while !finished.load(Ordering::Acquire) {
                        executor.timer(Duration::from_millis(10)).await;
                    }
                }
            }
        })
        .detach();
        grant.boot(cx);
        let executor = cx.background_executor().clone();
        cx.spawn(async move |weak, cx| {
            loop {
                executor.timer(Duration::from_secs(15)).await;
                if weak.update(cx, |this, cx| this.refresh_status(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        grant
    }

    fn boot(&mut self, cx: &mut Context<Self>) {
        self.work(
            "Abriendo Grant…",
            false,
            |cancel, _| {
                let paths = Paths::resolve()?;
                let recovery = publication::recover(&paths);
                let catalog = paths.load()?;
                let cli = Cli::detect(cancel);
                let layout = Layout::resolve(&paths).ok();
                Ok((paths, catalog, recovery, cli, layout))
            },
            |this, (paths, catalog, recovery, cli, layout), cx| {
                this.paths = Some(paths);
                this.terminal_layout = layout;
                this.catalog = catalog;
                this.pending = recovery.is_err();
                this.notice = recovery
                    .err()
                    .map(|error| Err(format!("Publicación pendiente. {error}")));
                this.loaded = true;
                this.set_cli(cli);
                this.scan_browsers();
                this.check_terminal();
                this.scope = this.initial_scope();
                this.page = if this.catalog.onboarded {
                    Page::Profiles
                } else {
                    Page::Setup
                };
                this.refresh_status(cx);
                if this.catalog.onboarded {
                    this.sync_config(false, false, cx);
                } else {
                    this.scan_config(cx);
                }
            },
            cx,
        );
    }

    fn scan_browsers(&mut self) {
        self.browsers = Browser::ALL
            .into_iter()
            .filter(|browser| browser.installed())
            .collect();
        self.browser_icons = self
            .browsers
            .iter()
            .copied()
            .filter_map(|browser| browser.app_icon().map(|icon| (browser, Arc::new(icon))))
            .collect();
    }

    fn set_cli(&mut self, cli: Option<Cli>) {
        self.aws = cli
            .clone()
            .zip(self.paths.clone())
            .map(|(cli, paths)| Aws::new(paths, cli, self.launcher.clone()));
        self.cli = cli;
    }

    pub(super) fn terminal_layout(&self) -> Option<Layout> {
        self.terminal_layout.clone()
    }

    fn check_terminal(&mut self) {
        self.terminal = self
            .terminal_layout()
            .map(|layout| install::status(&layout));
        self.agents = self
            .agents_layout()
            .map(|layout| agents::status(&layout))
            .unwrap_or_default();
    }

    pub(super) fn agents_layout(&self) -> Option<agents::Layout> {
        self.paths
            .as_ref()
            .and_then(|paths| agents::Layout::resolve(paths).ok())
    }

    /// Registers Grant's MCP server with a coding agent, or removes it.
    fn set_agent(&mut self, agent: Agent, installed: bool, cx: &mut Context<Self>) {
        let Some(layout) = self.agents_layout() else {
            self.fail("No se pudo ubicar el ejecutable de Grant.");
            return;
        };
        self.work(
            if installed {
                "Registrando el servidor MCP…"
            } else {
                "Quitando el servidor MCP…"
            },
            false,
            move |_, _| {
                if installed {
                    agents::install(&layout, agent)
                } else {
                    agents::uninstall(&layout, agent)
                }
            },
            move |this, statuses, _| {
                this.notice = Some(Ok(if installed {
                    format!(
                        "Servidor MCP registrado en {}. Reinicia sus sesiones para ver las herramientas de Grant.",
                        agent.name()
                    )
                } else {
                    format!("Servidor MCP quitado de {}.", agent.name())
                }));
                this.agents = statuses;
            },
            cx,
        );
    }

    /// Installs or removes the `grant` command for the terminal.
    fn set_terminal(&mut self, installed: bool, cx: &mut Context<Self>) {
        let Some(layout) = self.terminal_layout() else {
            self.fail("No se pudo ubicar el ejecutable de Grant.");
            return;
        };
        self.work(
            if installed {
                "Instalando la CLI…"
            } else {
                "Quitando la CLI…"
            },
            false,
            move |_, _| {
                if installed {
                    install::install(&layout)
                } else {
                    install::uninstall(&layout)
                }
            },
            move |this, status, _| {
                this.notice = Some(Ok(if installed {
                    format!(
                        "CLI instalada para {}. Abre una terminal nueva para usar grant.",
                        status
                            .shells
                            .iter()
                            .map(|shell| shell.name())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                } else {
                    "CLI quitada. Las terminales abiertas conservan la función hasta cerrarse."
                        .into()
                }));
                this.terminal = Some(status);
            },
            cx,
        );
    }

    fn detect(&mut self, cx: &mut Context<Self>) {
        self.scan_browsers();
        let paths = self.paths.clone();
        self.work(
            "Comprobando AWS CLI y navegadores…",
            false,
            move |cancel, _| {
                let layout = paths.and_then(|paths| Layout::resolve(&paths).ok());
                Ok((Cli::detect(cancel), layout))
            },
            |this, (cli, layout), cx| {
                this.terminal_layout = layout;
                this.check_terminal();
                this.set_cli(cli);
                this.refresh_status(cx);
            },
            cx,
        );
    }

    fn refresh_status(&self, cx: &mut Context<Self>) {
        let Some(paths) = self.paths.clone() else {
            return;
        };
        let catalog = self.catalog.clone();
        let aws = self.aws.clone();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |weak, cx| {
            let statuses = executor
                .spawn(async move {
                    let mut statuses = catalog
                        .connections
                        .iter()
                        .map(|connection| {
                            (
                                connection.id.clone(),
                                aws::session_status(&paths, connection),
                            )
                        })
                        .collect::<HashMap<_, _>>();
                    if let Some(aws) = aws {
                        statuses.extend(catalog.profiles.iter().filter_map(|profile| {
                            if matches!(profile.access, Access::Assume { .. } | Access::Cli { .. })
                            {
                                aws.assume_status(&catalog, profile)
                                    .map(|status| (profile.id.clone(), status))
                            } else {
                                None
                            }
                        }));
                    }
                    (catalog, statuses)
                })
                .await;
            let (catalog, statuses) = statuses;
            let _ = weak.update(cx, |this, cx| {
                if this.catalog == catalog {
                    this.status = statuses;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn work<T: Send + 'static>(
        &mut self,
        label: &'static str,
        can_cancel: bool,
        work: impl FnOnce(&Cancellation, &(dyn Fn() + Sync)) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        self.notice = None;
        let cancel = Cancellation::default();
        let waiting = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        self.busy = Some(Busy {
            label,
            cancel: can_cancel.then(|| cancel.clone()),
            waiting: waiting.clone(),
            finished: finished.clone(),
        });
        let executor = cx.background_executor().clone();
        let poll = executor.clone();
        let signal = waiting.clone();
        cx.spawn(async move |weak, cx| {
            while !signal.load(Ordering::Acquire) {
                poll.timer(Duration::from_millis(80)).await;
                if !weak
                    .read_with(cx, |this, _| {
                        this.busy
                            .as_ref()
                            .is_some_and(|busy| Arc::ptr_eq(&busy.waiting, &signal))
                    })
                    .unwrap_or(false)
                {
                    return;
                }
            }
            let _ = weak.update(cx, |_, cx| cx.notify());
        })
        .detach();
        cx.spawn(async move |weak, cx| {
            let result = executor
                .spawn(async move {
                    let result = work(&cancel, &|| waiting.store(true, Ordering::Release));
                    finished.store(true, Ordering::Release);
                    result
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.busy = None;
                if this.closing {
                    cx.quit();
                    return;
                }
                match result {
                    Ok(value) => done(this, value, cx),
                    Err(error) => {
                        this.notice = Some(Err(error));
                        this.refresh_status(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn recover(&mut self, cx: &mut Context<Self>) {
        let Some(paths) = self.paths.clone() else {
            return;
        };
        self.work(
            "Recuperando publicación…",
            false,
            move |_, _| {
                publication::recover(&paths)?;
                paths.load()
            },
            |this, catalog, cx| {
                this.pending = false;
                this.catalog = catalog;
                this.navigate(Page::Profiles);
                this.notice = Some(Ok("Publicación recuperada.".into()));
                this.refresh_status(cx);
            },
            cx,
        );
    }

    fn save(
        &mut self,
        next: Catalog,
        destination: Page,
        message: &'static str,
        cx: &mut Context<Self>,
    ) {
        let Some(paths) = self.paths.clone() else {
            return;
        };
        let mut next = next;
        next.selected = self.scope.id().map(str::to_owned);
        let base = self.catalog.clone();
        self.work(
            "Guardando catálogo…",
            false,
            move |_, _| {
                paths.save(&base, &next)?;
                Ok(next)
            },
            move |this, next, _| {
                this.catalog = next;
                if destination != this.page {
                    this.navigate(destination);
                }
                if !message.is_empty() {
                    this.notice = Some(Ok(message.into()));
                }
            },
            cx,
        );
    }

    fn publish(
        &mut self,
        next: Catalog,
        patches: Vec<Patch>,
        destination: Page,
        message: &'static str,
        cx: &mut Context<Self>,
    ) {
        let Some(paths) = self.paths.clone() else {
            return;
        };
        let mut next = next;
        next.selected = self.scope.id().map(str::to_owned);
        let select_connection = (destination == Page::Profile)
            .then(|| {
                next.connections
                    .last()
                    .map(|connection| connection.id.clone())
            })
            .flatten();
        let base = self.catalog.clone();
        self.work(
            "Guardando cambios…",
            false,
            move |_, _| {
                let result = publication::publish(&paths, &base, &next, patches);
                let pending = publication::pending(&paths).unwrap_or(true);
                Ok((next, result, pending))
            },
            move |this, (next, result, pending), cx| {
                this.pending = pending;
                match result {
                    Ok(()) => {
                        this.catalog = next;
                        if let Some(connection) = select_connection {
                            this.edit_profile(None, cx);
                            this.choose_connection(connection, cx);
                        } else {
                            this.navigate(destination);
                        }
                        this.notice = Some(Ok(message.into()));
                        this.refresh_status(cx);
                    }
                    Err(error) => this.notice = Some(Err(error)),
                }
            },
            cx,
        );
    }

    fn navigate(&mut self, page: Page) {
        self.page = page;
        self.field_observers.clear();
        self.fields.clear();
        self.draft = Draft::default();
        self.notice = None;
        self.menu = None;
        self.moving = false;
    }

    fn initial_scope(&self) -> Scope {
        if let Some(id) = &self.catalog.selected
            && self.catalog.organization(id).is_some()
        {
            return Scope::Org(id.clone());
        }
        let unsorted = self
            .catalog
            .profiles
            .iter()
            .any(|profile| self.catalog.organization_for(profile).is_none());
        match self.catalog.organizations.first() {
            Some(org) if !unsorted => Scope::Org(org.id.clone()),
            _ => Scope::Unsorted,
        }
    }

    /// The selected organization, or `None` when "Sin organizar" is shown.
    fn active(&self) -> Option<&Organization> {
        self.catalog.organization(self.scope.id()?)
    }

    fn scope_name(&self, organization: Option<&str>) -> String {
        organization
            .and_then(|id| self.catalog.organization(id))
            .map_or_else(|| "Sin organizar".into(), |org| org.name.clone())
    }

    fn connection(&self, id: &str) -> Option<&Connection> {
        self.catalog.connection(id)
    }

    fn draft_connection(&self) -> Option<&Connection> {
        self.connection(self.draft.connection.as_deref()?)
    }

    fn input(
        &mut self,
        key: &'static str,
        text: &str,
        placeholder: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.fields
            .insert(key, cx.new(|cx| Input::new(text, placeholder, cx)));
    }

    fn first_input(&self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.fields.get(key) {
            let focus = input.read(cx).focus.clone();
            window.focus(&focus, cx);
        }
    }

    fn observe_field(
        &mut self,
        key: &'static str,
        on_change: impl Fn(&mut Self) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.field_observers
            .push(cx.observe(&self.fields[key], move |this, _, cx| {
                on_change(this);
                cx.notify();
            }));
    }

    fn text(&self, key: &str, cx: &App) -> String {
        self.fields
            .get(key)
            .map(|input| input.read(cx).text.trim().to_string())
            .unwrap_or_default()
    }

    fn fail(&mut self, message: impl Into<String>) {
        self.notice = Some(Err(message.into()));
    }

    fn finish_setup(&mut self, cx: &mut Context<Self>) {
        self.sync_config(true, false, cx);
    }

    /// Reads what onboarding would import, without changing anything.
    fn scan_config(&mut self, cx: &mut Context<Self>) {
        let Some(paths) = self.paths.clone() else {
            return;
        };
        let catalog = self.catalog.clone();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |weak, cx| {
            let found = executor
                .spawn(async move { access::discover(&paths.config, &catalog, false) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.found = Some(found);
                cx.notify();
            });
        })
        .detach();
    }

    /// Adopts the sections of the AWS config Grant does not own yet: each
    /// `sso-session` becomes a connection and each profile lands in Sin
    /// organizar. `onboard` also completes the first-run setup; `manual`
    /// reports when there is nothing new and what was left out.
    fn sync_config(&mut self, onboard: bool, manual: bool, cx: &mut Context<Self>) {
        let Some(paths) = self.paths.clone() else {
            return;
        };
        if self.pending {
            return;
        }
        let base = self.catalog.clone();
        self.work(
            if onboard {
                "Importando tu config de AWS…"
            } else {
                "Leyendo tu config de AWS…"
            },
            false,
            move |_, _| {
                let mut start = base.clone();
                start.onboarded |= onboard;
                let found = match access::discover(&paths.config, &start, manual) {
                    Ok(found) => found,
                    Err(error) if onboard => {
                        paths.save(&base, &start)?;
                        return Ok(Synced {
                            catalog: Some(start),
                            error: Some(error),
                            ..Synced::default()
                        });
                    }
                    Err(error) => return Err(error),
                };
                let mut synced = Synced {
                    connections: found.connections.len(),
                    profiles: found.profiles.len(),
                    skipped: found.skipped.iter().map(|(name, _)| name.clone()).collect(),
                    ..Synced::default()
                };
                if found.is_empty() {
                    if onboard {
                        paths.save(&base, &start)?;
                        synced.catalog = Some(start);
                    }
                    return Ok(synced);
                }
                match publication::publish(&paths, &base, &found.catalog, found.patches) {
                    Ok(()) => synced.catalog = Some(found.catalog),
                    Err(error) => synced.error = Some(error),
                }
                synced.pending = publication::pending(&paths).unwrap_or(true);
                Ok(synced)
            },
            move |this, synced, cx| {
                this.pending = synced.pending;
                let changed = synced.catalog.is_some();
                if let Some(catalog) = synced.catalog {
                    this.catalog = catalog;
                    if onboard {
                        this.scope = this.initial_scope();
                        this.navigate(Page::Profiles);
                    }
                    this.refresh_status(cx);
                }
                if let Some(error) = synced.error {
                    this.notice = Some(Err(error));
                    return;
                }
                let mut message = String::new();
                if changed && synced.profiles + synced.connections > 0 {
                    message = imported_message(synced.profiles, synced.connections);
                }
                if (onboard || manual) && !synced.skipped.is_empty() {
                    message.push_str(&format!(
                        "{}No se importaron: {}.",
                        if message.is_empty() { "" } else { " " },
                        synced.skipped.join(", ")
                    ));
                }
                if message.is_empty() && manual {
                    message = "Tu config de AWS no tiene perfiles ni conexiones nuevos.".into();
                }
                if !message.is_empty() {
                    this.notice = Some(Ok(message));
                }
            },
            cx,
        );
    }

    fn browser_default(&mut self, browser: Browser, cx: &mut Context<Self>) {
        let mut next = self.catalog.clone();
        next.browser = Some(browser);
        self.save(next, self.page, "", cx);
    }

    fn select_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        self.scope = scope;
        self.search
            .update(cx, |input, cx| input.set_text(String::new(), cx));
        self.navigate(Page::Profiles);
    }

    fn edit_org(
        &mut self,
        organization: Option<&Organization>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(Page::Organization);
        self.draft.original = organization.map(|org| org.id.clone());
        self.draft.color = organization.map_or_else(
            || {
                // Suggest the first palette color no organization uses yet.
                view::ORG_COLORS
                    .iter()
                    .map(|(_, color)| *color)
                    .find(|color| {
                        !self
                            .catalog
                            .organizations
                            .iter()
                            .any(|org| org.color == *color)
                    })
                    .unwrap_or(view::ORG_COLORS[0].1)
            },
            |org| org.color,
        );
        self.draft.custom_color = !view::ORG_COLORS
            .iter()
            .any(|(_, color)| *color == self.draft.color);
        self.input(
            "name",
            organization.map_or("", |org| org.name.as_str()),
            "Nombre del cliente, empresa o proyecto",
            cx,
        );
        self.observe_field("name", |_| {}, cx);
        self.first_input("name", window, cx);
    }

    fn save_org(&mut self, cx: &mut Context<Self>) {
        let name = self.text("name", cx);
        if name.is_empty() || name.chars().count() > 80 {
            self.fail("Escribe un nombre de hasta 80 caracteres.");
            return;
        }
        let color = self.draft.color;
        let mut next = self.catalog.clone();
        let id = self.draft.original.clone().unwrap_or_else(catalog::id);
        let organization = Organization {
            id: id.clone(),
            icon: monogram(&name),
            name,
            color,
        };
        if let Some(previous) = next.organizations.iter_mut().find(|org| org.id == id) {
            *previous = organization;
        } else {
            next.organizations.push(organization);
        }
        self.scope = Scope::Org(id);
        self.save(next, Page::Profiles, "Organización guardada.", cx);
    }

    fn confirm_delete_org(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(org) = self
            .draft
            .original
            .as_deref()
            .and_then(|id| self.catalog.organization(id))
            .cloned()
        else {
            return;
        };
        let count = self
            .catalog
            .profiles
            .iter()
            .filter(|profile| profile.organization.as_deref() == Some(org.id.as_str()))
            .count();
        let detail = match count {
            0 => "No tiene perfiles.".to_string(),
            1 => "Su perfil pasará a Sin organizar.".to_string(),
            n => format!("Sus {n} perfiles pasarán a Sin organizar."),
        };
        let confirm = window.prompt(
            gpui::PromptLevel::Warning,
            &format!("¿Eliminar «{}»?", org.name),
            Some(&detail),
            &["Cancelar", "Eliminar"],
            cx,
        );
        cx.spawn(async move |weak, cx| {
            if confirm.await == Ok(1) {
                let _ = weak.update(cx, |this, cx| {
                    if !this.editable() {
                        return;
                    }
                    let mut next = this.catalog.clone();
                    next.organizations.retain(|item| item.id != org.id);
                    for profile in &mut next.profiles {
                        if profile.organization.as_deref() == Some(org.id.as_str()) {
                            profile.organization = None;
                        }
                    }
                    this.scope = Scope::Unsorted;
                    this.save(next, Page::Profiles, "Organización eliminada.", cx);
                });
            }
        })
        .detach();
    }

    fn move_profile(&mut self, id: &str, organization: Option<String>, cx: &mut Context<Self>) {
        self.menu = None;
        self.moving = false;
        let mut next = self.catalog.clone();
        let Some(profile) = next.profiles.iter_mut().find(|profile| profile.id == id) else {
            return;
        };
        profile.organization = organization.clone();
        let message = format!(
            "«{}» ahora está en {}.",
            profile.alias,
            self.scope_name(organization.as_deref())
        );
        let Some(paths) = self.paths.clone() else {
            return;
        };
        let base = self.catalog.clone();
        next.selected = self.scope.id().map(str::to_owned);
        self.work(
            "Moviendo perfil…",
            false,
            move |_, _| {
                paths.save(&base, &next)?;
                Ok(next)
            },
            move |this, next, _| {
                this.catalog = next;
                this.notice = Some(Ok(message));
            },
            cx,
        );
    }

    /// Session state shown for a profile, `None` when it has none (IAM web).
    fn profile_state(&self, profile: &Profile) -> Option<SessionStatus> {
        match &profile.access {
            Access::Iam => None,
            Access::Assume { .. } | Access::Cli { .. } => self.status.get(&profile.id).copied(),
            Access::Sso if profile.external_session.is_some() => Some(SessionStatus::Managed),
            Access::Sso => self.status.get(&profile.connection).copied(),
        }
    }

    fn primary(&self, profile: &Profile) -> Primary {
        let state = self.profile_state(profile);
        match (&profile.access, state) {
            (Access::Iam, _) => Primary::Console,
            (_, Some(SessionStatus::Missing)) => Primary::SignIn,
            (_, Some(SessionStatus::Expired)) => Primary::Renew,
            (Access::Assume { .. } | Access::Cli { .. }, _) => Primary::Test,
            (Access::Sso, _) => Primary::Console,
        }
    }

    fn run_primary(&mut self, profile: Profile, cx: &mut Context<Self>) {
        match self.primary(&profile) {
            Primary::Console => self.open_console(profile.id, cx),
            Primary::SignIn | Primary::Renew | Primary::Test => self.renew_profile(profile, cx),
        }
    }

    fn query(&self, cx: &App) -> String {
        self.search.read(cx).text.trim().to_lowercase()
    }

    /// Profiles on the Profiles page: the scope's, or every match while searching.
    fn visible_profiles(&self, cx: &App) -> Vec<&Profile> {
        let query = self.query(cx);
        let mut profiles: Vec<_> = if query.is_empty() {
            let scope = self
                .scope
                .id()
                .filter(|id| self.catalog.organization(id).is_some());
            self.catalog
                .profiles
                .iter()
                .filter(|profile| self.catalog.organization_for(profile) == scope)
                .collect()
        } else {
            let words: Vec<_> = query.split_whitespace().collect();
            self.catalog
                .profiles
                .iter()
                .filter(|profile| {
                    let haystack = [
                        profile.alias.as_str(),
                        profile.cli_name.as_str(),
                        profile.account_id.as_str(),
                        profile.account_name.as_str(),
                        profile.role.as_str(),
                        &self.scope_name(self.catalog.organization_for(profile)),
                    ]
                    .join(" ")
                    .to_lowercase();
                    words.iter().all(|word| haystack.contains(word))
                })
                .collect()
        };
        profiles.sort_by_cached_key(|profile| profile.alias.to_lowercase());
        profiles
    }

    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.page, Page::Profiles) {
            if self.page == Page::Setup || !self.available() {
                return;
            }
            self.navigate(Page::Profiles);
        }
        let focus = self.search.read(cx).focus.clone();
        window.focus(&focus, cx);
    }

    fn run_first_match(&mut self, cx: &mut Context<Self>) {
        if self.query(cx).is_empty() || !self.editable() {
            return;
        }
        if let Some(profile) = self.visible_profiles(cx).first().map(|p| (*p).clone()) {
            self.run_primary(profile, cx);
        }
    }

    fn copy_cli(&mut self, profile: &Profile, cx: &mut Context<Self>) {
        self.menu = None;
        if let Some(name) = profile.cli_name() {
            cx.write_to_clipboard(ClipboardItem::new_string(format!("--profile {name}")));
            self.notice = Some(Ok(format!("Copiado: --profile {name}")));
        }
    }

    fn new_connection(
        &mut self,
        back_to_profile: bool,
        prefill: Option<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(Page::NewConnection);
        self.draft.back_to_profile = back_to_profile;
        let (url, region) = prefill.unwrap_or_default();
        self.input("url", &url, "https://tu-organizacion.awsapps.com/start", cx);
        self.input("region", &region, "us-east-1", cx);
        self.input("name", "", "Se toma del portal si lo dejas vacío", cx);
        self.first_input("url", window, cx);
    }

    fn save_connection(&mut self, cx: &mut Context<Self>) {
        let start_url = self.text("url", cx);
        let region = self.text("region", cx);
        if !aws::valid_start_url(&start_url) {
            self.fail("Escribe la URL del portal de acceso, por ejemplo https://tu-organizacion.awsapps.com/start.");
            return;
        }
        if !aws::valid_region(&region) {
            self.fail("Escribe la región donde vive Identity Center, por ejemplo us-east-1.");
            return;
        }
        let mut name = self.text("name", cx);
        if name.is_empty() {
            name = portal_name(&start_url);
        }
        if name.chars().count() > 80 {
            self.fail("El nombre admite hasta 80 caracteres.");
            return;
        }
        let old = self
            .draft
            .original
            .as_deref()
            .and_then(|id| self.connection(id))
            .cloned();
        let id = old.as_ref().map_or_else(catalog::id, |old| old.id.clone());
        let connection = Connection {
            session: old
                .as_ref()
                .map_or_else(|| format!("grant-{id}"), |old| old.session.clone()),
            id,
            name,
            start_url,
            region,
            extra: old
                .as_ref()
                .map(|old| old.extra.clone())
                .unwrap_or_default(),
        };
        let mut next = self.catalog.clone();
        if let Some(previous) = next
            .connections
            .iter_mut()
            .find(|item| item.id == connection.id)
        {
            if next
                .profiles
                .iter()
                .any(|profile| profile.connection == connection.id)
            {
                if connection.start_url != previous.start_url
                    || connection.region != previous.region
                {
                    self.fail("Crea otra conexión para usar una Start URL o región distinta con nuevos perfiles.");
                    return;
                }
                previous.name = connection.name;
                self.save(next, Page::Connections, "Conexión guardada.", cx);
                return;
            }
            // Rotate the session when its Identity Center changes so old cached
            // credentials cannot be reused for a different portal or region.
            let mut connection = connection;
            if connection.start_url != previous.start_url || connection.region != previous.region {
                connection.session = format!("grant-{}", catalog::id());
            }
            let patch = match &old {
                Some(old) if old.session != connection.session => Patch {
                    before: None,
                    after: Some(Section::session(&connection)),
                },
                _ => Patch {
                    before: old.as_ref().map(Section::session),
                    after: Some(Section::session(&connection)),
                },
            };
            *previous = connection;
            self.publish(
                next,
                vec![patch],
                Page::Connections,
                "Conexión guardada.",
                cx,
            );
            return;
        }
        next.connections.push(connection.clone());
        let patch = Patch {
            before: None,
            after: Some(Section::session(&connection)),
        };
        let for_profile = self.draft.back_to_profile;
        self.publish(
            next,
            vec![patch],
            if for_profile {
                Page::Profile
            } else {
                Page::Connections
            },
            "Conexión guardada.",
            cx,
        );
    }

    fn edit_connection(
        &mut self,
        connection: &Connection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(Page::NewConnection);
        self.draft.original = Some(connection.id.clone());
        self.input(
            "url",
            &connection.start_url,
            "https://tu-organizacion.awsapps.com/start",
            cx,
        );
        self.input("region", &connection.region, "us-east-1", cx);
        self.input(
            "name",
            &connection.name,
            "Se toma del portal si lo dejas vacío",
            cx,
        );
        self.first_input("name", window, cx);
    }

    fn confirm_delete_connection(
        &mut self,
        connection: Connection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .catalog
            .profiles
            .iter()
            .any(|profile| profile.connection == connection.id)
        {
            self.fail("Mueve o elimina primero los perfiles que usan esta conexión.");
            return;
        }
        let confirm = window.prompt(
            gpui::PromptLevel::Warning,
            &format!("¿Eliminar la conexión «{}»?", connection.name),
            Some("Grant quitará su sso-session del config de AWS."),
            &["Cancelar", "Eliminar"],
            cx,
        );
        cx.spawn(async move |weak, cx| {
            if confirm.await == Ok(1) {
                let _ = weak.update(cx, |this, cx| {
                    if !this.editable() || this.connection(&connection.id) != Some(&connection) {
                        return;
                    }
                    let mut next = this.catalog.clone();
                    next.connections.retain(|item| item.id != connection.id);
                    this.publish(
                        next,
                        vec![Patch {
                            before: Some(Section::session(&connection)),
                            after: None,
                        }],
                        Page::Connections,
                        "Conexión eliminada.",
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    fn adapter(&mut self) -> Option<Aws> {
        if self.aws.is_none() {
            self.fail(aws::Error::CliMissing.to_string());
        }
        self.aws.clone()
    }

    fn connect(&mut self, connection: Connection, cx: &mut Context<Self>) {
        let Some(aws) = self.adapter() else {
            return;
        };
        let browser = self.catalog.browser;
        self.work(
            "Conectando con Identity Center…",
            true,
            move |cancel, waiting| {
                aws.login(
                    &connection,
                    Login {
                        browser,
                        cancel,
                        waiting,
                    },
                )
                .map_err(|error| error.to_string())
            },
            |this, (), cx| {
                this.notice = Some(Ok("Sesión iniciada.".into()));
                this.refresh_status(cx);
            },
            cx,
        );
    }

    fn edit_profile(&mut self, existing: Option<&Profile>, cx: &mut Context<Self>) {
        self.navigate(Page::Profile);
        self.input(
            "alias",
            existing.map_or("", |profile| profile.alias.as_str()),
            "Cuenta / Rol",
            cx,
        );
        self.input(
            "cli",
            existing.map_or("", |profile| profile.cli_name.as_str()),
            "cuenta-rol",
            cx,
        );
        self.input(
            "region",
            existing.map_or("", |profile| profile.region.as_str()),
            "Opcional",
            cx,
        );
        self.draft.organization = existing.map_or_else(
            || self.scope.id().map(str::to_owned),
            |profile| self.catalog.organization_for(profile).map(str::to_owned),
        );
        if let Some(profile) = existing {
            self.draft.original = Some(profile.id.clone());
            self.draft.connection = Some(profile.connection.clone());
            self.draft.account = Some(Account {
                account_id: profile.account_id.clone(),
                account_name: profile.account_name.clone(),
            });
            self.draft.role = Some(profile.role.clone());
            self.draft.browser = profile.browser;
            // Opaque CLI profiles only carry Grant-side details.
            self.draft.reference =
                matches!(profile.access, Access::Cli { .. }) || profile.external_session.is_some();
            match &profile.access {
                Access::Sso | Access::Cli { .. } => {}
                Access::Iam => self.draft.profile_type = ProfileType::Iam,
                Access::Assume {
                    source, role_arn, ..
                } => {
                    self.draft.profile_type = ProfileType::Assume;
                    self.draft.source = Some(source.clone());
                    self.draft.advanced = access::role_arn(&profile.account_id, &profile.role, "")
                        .is_ok_and(|standard| standard != *role_arn);
                    self.input(
                        "role-path",
                        if self.draft.advanced { role_arn } else { "" },
                        "/equipo/ o ARN",
                        cx,
                    );
                    self.refresh_sources(cx);
                }
            }
        }
        self.input(
            "find-connection",
            "",
            "Buscar por nombre, portal o región",
            cx,
        );
        self.observe_field(
            "find-connection",
            |this| {
                this.draft
                    .connection_scroll
                    .scroll_to_item_strict(0, ScrollStrategy::Top);
            },
            cx,
        );
        self.input("find-account", "", "Buscar por nombre o ID", cx);
        self.observe_field(
            "find-account",
            |this| {
                this.draft
                    .account_scroll
                    .scroll_to_item_strict(0, ScrollStrategy::Top);
            },
            cx,
        );
        self.input(
            "account-id",
            existing.map_or("", |p| p.account_id.as_str()),
            "012345678901",
            cx,
        );
        self.input(
            "role-name",
            existing.map_or("", |p| p.role.as_str()),
            "ReadOnly",
            cx,
        );
        if !self.fields.contains_key("role-path") {
            self.input("role-path", "", "/equipo/ o ARN", cx);
        }
        if existing.is_none()
            && let [connection] = self.catalog.connections.as_slice()
        {
            let id = connection.id.clone();
            self.choose_connection(id, cx);
        }
    }

    fn choose_profile_type(&mut self, kind: ProfileType, cx: &mut Context<Self>) {
        self.draft.profile_type = kind;
        self.notice = None;
        if kind == ProfileType::Assume {
            self.refresh_sources(cx);
        }
    }

    fn refresh_sources(&mut self, cx: &mut Context<Self>) {
        let Some(paths) = self.paths.clone() else {
            return;
        };
        let catalog = self.catalog.clone();
        let editing = self.draft.original.clone();
        self.work(
            "Leyendo orígenes de AWS CLI…",
            false,
            move |_, _| access::choices(&paths.config, &catalog, editing.as_deref()),
            |this, sources, _| this.draft.sources = sources,
            cx,
        );
    }

    fn choose_connection(&mut self, id: String, cx: &mut Context<Self>) {
        self.draft.picking_connection = false;
        if self.draft.connection.as_ref() == Some(&id) {
            return;
        }
        self.draft.connection = Some(id);
        self.draft.accounts = None;
        self.draft.account = None;
        self.draft.roles = None;
        self.draft.role = None;
        self.draft.account_scroll = UniformListScrollHandle::default();
        self.fields["find-account"].update(cx, |input, cx| input.set_text(String::new(), cx));
        self.update_profile_name(cx);
        self.notice = None;
        if self.draft.original.is_none()
            && self
                .draft
                .connection
                .as_ref()
                .and_then(|id| self.status.get(id))
                == Some(&SessionStatus::Ready)
        {
            self.load_assignments(false, cx);
        }
    }

    fn load_assignments(&mut self, roles: bool, cx: &mut Context<Self>) {
        let Some(connection) = self.draft_connection().cloned() else {
            return;
        };
        let Some(aws) = self.adapter() else {
            return;
        };
        let browser = self.draft.browser.or(self.catalog.browser);
        let renewal = self
            .catalog
            .profiles
            .iter()
            .find(|profile| {
                profile.connection == connection.id
                    && profile.external_session.is_none()
                    && self.paths.as_ref().is_some_and(|paths| {
                        publication::ensure_owned(
                            &paths.config,
                            &Section::profile(profile, &connection),
                        )
                        .is_ok()
                    })
            })
            .cloned();
        if roles {
            let Some(account) = self
                .draft
                .account
                .as_ref()
                .map(|account| account.account_id.clone())
            else {
                return;
            };
            self.work(
                LOADING_ROLES,
                true,
                move |cancel, waiting| {
                    aws.roles(
                        &connection,
                        renewal.as_ref(),
                        &account,
                        Login {
                            browser,
                            cancel,
                            waiting,
                        },
                    )
                    .map_err(|error| error.to_string())
                },
                |this, mut roles, cx| {
                    roles.sort_by(|a, b| a.role_name.cmp(&b.role_name));
                    if !roles
                        .iter()
                        .any(|role| Some(&role.role_name) == this.draft.role.as_ref())
                    {
                        this.draft.role = None;
                        this.update_profile_name(cx);
                    }
                    this.draft.roles = Some(roles);
                    this.refresh_status(cx);
                },
                cx,
            );
        } else {
            self.work(
                "Cargando cuentas de Identity Center…",
                true,
                move |cancel, waiting| {
                    aws.accounts(
                        &connection,
                        renewal.as_ref(),
                        Login {
                            browser,
                            cancel,
                            waiting,
                        },
                    )
                    .map_err(|error| error.to_string())
                },
                |this, mut accounts, cx| {
                    accounts.sort_by_cached_key(|account| {
                        (
                            account.account_name.to_lowercase(),
                            account.account_id.clone(),
                        )
                    });
                    if let Some(account) = &this.draft.account {
                        this.draft.account = accounts
                            .iter()
                            .find(|candidate| candidate.account_id == account.account_id)
                            .cloned();
                        if this.draft.account.is_none() {
                            this.draft.roles = None;
                            this.draft.role = None;
                        }
                        this.update_profile_name(cx);
                    }
                    this.draft.accounts = Some(accounts);
                    this.refresh_status(cx);
                },
                cx,
            );
        }
    }

    fn select_account(&mut self, account: Account, cx: &mut Context<Self>) {
        if self
            .draft
            .account
            .as_ref()
            .map(|current| &current.account_id)
            != Some(&account.account_id)
        {
            self.draft.roles = None;
            self.draft.role = None;
            self.draft.role_scroll = UniformListScrollHandle::default();
            self.update_profile_name(cx);
        }
        self.draft.account = Some(account);
        if self.draft.roles.is_none() {
            self.load_assignments(true, cx);
        }
    }

    fn select_role(&mut self, role: String, cx: &mut Context<Self>) {
        self.draft.role = Some(role);
        self.update_profile_name(cx);
    }

    fn update_profile_name(&mut self, cx: &mut Context<Self>) {
        if self.draft.original.is_some() {
            return;
        }
        let name = self
            .draft
            .account
            .as_ref()
            .zip(self.draft.role.as_deref())
            .map_or_else(String::new, |(account, role)| profile_name(account, role));
        let current = self.text("alias", cx);
        if current.is_empty() || current == self.draft.suggested_name {
            self.fields["alias"].update(cx, |input, cx| input.set_text(name.clone(), cx));
        }
        self.draft.suggested_name = name;
    }

    fn suggested_cli_name(&self) -> String {
        let Some((account, role)) = self.draft.account.as_ref().zip(self.draft.role.as_deref())
        else {
            return String::new();
        };
        let account_slug = cli_slug(&account.account_name, 55);
        let account_slug = if account_slug.is_empty() {
            &account.account_id
        } else {
            &account_slug
        };
        let role_slug = cli_slug(role, 64);
        let role_slug = if role_slug.is_empty() {
            "rol"
        } else {
            &role_slug
        };
        let base = format!("{account_slug}-{role_slug}");
        let taken = |name: &str| {
            self.catalog
                .profiles
                .iter()
                .any(|profile| profile.cli_name.eq_ignore_ascii_case(name))
        };
        if !taken(&base) {
            return base;
        }
        (2..)
            .map(|suffix| format!("{base}-{suffix}"))
            .find(|name| !taken(name))
            .expect("the finite catalog cannot contain every suffix")
    }

    fn suggested_assume_name(&self, alias: &str) -> String {
        let base = cli_slug(alias, 100);
        let base = if base.is_empty() {
            "assume".into()
        } else {
            base
        };
        let taken = |name: &str| {
            self.catalog
                .profiles
                .iter()
                .any(|profile| profile.cli_name.eq_ignore_ascii_case(name))
        };
        if !taken(&base) {
            return base;
        }
        (2..)
            .map(|suffix| format!("{base}-{suffix}"))
            .find(|name| !taken(name))
            .expect("the finite catalog cannot contain every suffix")
    }

    fn save_profile(&mut self, cx: &mut Context<Self>) {
        if self.draft.reference {
            self.save_reference(cx);
            return;
        }
        if self.draft.profile_type != ProfileType::Sso {
            self.save_access(cx);
            return;
        }
        let Some(connection) = self.draft_connection().cloned() else {
            self.fail("Elige una conexión.");
            return;
        };
        let old = self
            .draft
            .original
            .as_ref()
            .and_then(|id| {
                self.catalog
                    .profiles
                    .iter()
                    .find(|profile| &profile.id == id)
            })
            .cloned();
        let alias = self.text("alias", cx);
        if alias.is_empty() || alias.chars().count() > 100 {
            self.fail("Escribe un nombre de perfil de hasta 100 caracteres.");
            return;
        }
        let organization = self.draft_organization();
        if self.draft.account.is_none() || self.draft.role.is_none() {
            self.fail("Elige una cuenta y un rol.");
            return;
        }
        let mut name = old
            .as_ref()
            .map_or_else(|| self.text("cli", cx), |profile| profile.cli_name.clone());
        if name.is_empty() {
            name = self.suggested_cli_name();
        }
        let region = self.text("region", cx);
        if !aws::valid_name(&name) {
            self.fail("El nombre para AWS CLI admite hasta 128 letras ASCII, números, puntos, guiones y guiones bajos.");
            return;
        }
        if !region.is_empty() && !aws::valid_region(&region) {
            self.fail("Escribe una región de AWS válida.");
            return;
        }
        if self.catalog.profiles.iter().any(|profile| {
            profile.cli_name.eq_ignore_ascii_case(&name)
                && Some(&profile.id) != self.draft.original.as_ref()
        }) {
            self.fail("Ese nombre para AWS CLI ya está en el catálogo. Elige otro.");
            return;
        }
        let mut next = self.catalog.clone();
        let browser = self.draft.browser;
        let (Some(account), Some(role)) = (&self.draft.account, &self.draft.role) else {
            self.fail("Elige una cuenta y un rol.");
            return;
        };
        if !aws::valid_account(&account.account_id) || !aws::valid_role(role) {
            self.fail("AWS devolvió una cuenta o un rol inválido.");
            return;
        }
        let profile = Profile {
            access: crate::catalog::Access::Sso,
            id: old
                .as_ref()
                .map_or_else(catalog::id, |profile| profile.id.clone()),
            organization,
            connection: connection.id.clone(),
            alias,
            cli_name: name,
            account_id: account.account_id.clone(),
            account_name: account.account_name.clone(),
            role: role.clone(),
            region,
            browser,
            external_session: None,
            extra: old
                .as_ref()
                .map(|old| old.extra.clone())
                .unwrap_or_default(),
        };
        let session = Section::session(&connection);
        let before = old.as_ref().and_then(|profile| {
            self.connection(&profile.connection)
                .map(|previous| Section::profile(profile, previous))
        });
        let patches = vec![
            Patch {
                before: Some(session.clone()),
                after: Some(session),
            },
            Patch {
                before,
                after: Some(Section::profile(&profile, &connection)),
            },
        ];
        set_profile(&mut next, profile);
        self.publish(next, patches, Page::Profiles, "Perfil guardado.", cx);
    }

    /// Saves the Grant-side details of a profile whose section Grant keeps as is.
    fn save_reference(&mut self, cx: &mut Context<Self>) {
        let Some(mut profile) = self
            .draft
            .original
            .as_deref()
            .and_then(|id| self.catalog.profile(id))
            .cloned()
        else {
            return;
        };
        let alias = self.text("alias", cx);
        if alias.is_empty() || alias.chars().count() > 100 {
            self.fail("Escribe un nombre de perfil de hasta 100 caracteres.");
            return;
        }
        profile.alias = alias;
        profile.browser = self.draft.browser;
        profile.organization = self.draft_organization();
        let mut next = self.catalog.clone();
        set_profile(&mut next, profile);
        self.save(next, Page::Profiles, "Perfil guardado.", cx);
    }

    /// The organization chosen in the profile form, if it still exists.
    fn draft_organization(&self) -> Option<String> {
        self.draft
            .organization
            .clone()
            .filter(|id| self.catalog.organization(id).is_some())
    }

    fn save_access(&mut self, cx: &mut Context<Self>) {
        let old = self
            .draft
            .original
            .as_deref()
            .and_then(|id| self.catalog.profile(id));
        let organization = self.draft_organization();
        let alias = self.text("alias", cx);
        if alias.is_empty() || alias.chars().count() > 100 {
            self.fail("Escribe un nombre de perfil de hasta 100 caracteres.");
            return;
        }
        let account_id = self.text("account-id", cx);
        if let Err(error) = access::iam_url(&account_id) {
            self.fail(error);
            return;
        }
        let mut profile = Profile {
            access: Access::Iam,
            id: old.map_or_else(catalog::id, |profile| profile.id.clone()),
            organization,
            connection: String::new(),
            alias,
            cli_name: String::new(),
            account_id,
            account_name: String::new(),
            role: String::new(),
            region: String::new(),
            browser: None,
            external_session: None,
            extra: Vec::new(),
        };
        if self.draft.profile_type == ProfileType::Assume {
            let Some(source) = self.draft.source.clone() else {
                self.fail("Elige un perfil de origen.");
                return;
            };
            profile.cli_name = old.map_or_else(|| self.text("cli", cx), |p| p.cli_name.clone());
            if profile.cli_name.is_empty() {
                profile.cli_name = self.suggested_assume_name(&profile.alias);
            }
            profile.role = self.text("role-name", cx);
            profile.region = self.text("region", cx);
            profile.browser = self.draft.browser;
            if !aws::valid_name(&profile.cli_name)
                || (!profile.region.is_empty() && !aws::valid_region(&profile.region))
            {
                self.fail("Escribe un nombre CLI válido y, si aplica, una región válida.");
                return;
            }
            if self
                .catalog
                .profiles
                .iter()
                .any(|p| p.id != profile.id && p.cli_name.eq_ignore_ascii_case(&profile.cli_name))
            {
                self.fail("Ese nombre CLI ya está en el catálogo. Elige otro.");
                return;
            }
            let advanced = if self.draft.advanced {
                self.text("role-path", cx)
            } else {
                String::new()
            };
            let role_arn = match access::role_arn(&profile.account_id, &profile.role, &advanced) {
                Ok(arn) => arn,
                Err(error) => {
                    self.fail(error);
                    return;
                }
            };
            profile.access = Access::Assume { source, role_arn };
            profile.extra = old.map(|old| old.extra.clone()).unwrap_or_default();
        }
        let mut next = self.catalog.clone();
        set_profile(&mut next, profile.clone());
        let sections = (|| {
            Ok::<_, String>((
                old.map(|p| access::section(&self.catalog, p))
                    .transpose()?
                    .flatten(),
                access::section(&next, &profile)?,
            ))
        })();
        match sections {
            Ok((before, Some(after))) => self.publish(
                next,
                vec![Patch {
                    before,
                    after: Some(after),
                }],
                Page::Profiles,
                "Perfil guardado.",
                cx,
            ),
            Ok((_, None)) => self.save(next, Page::Profiles, "Acceso IAM guardado.", cx),
            Err(error) => self.fail(error),
        }
    }

    fn delete_profile(&mut self, profile: &Profile, cx: &mut Context<Self>) {
        let mut next = self.catalog.clone();
        next.profiles.retain(|p| p.id != profile.id);
        if matches!(profile.access, Access::Iam) {
            self.save(next, Page::Profiles, "Perfil eliminado.", cx);
            return;
        }
        match access::section(&self.catalog, profile) {
            Ok(before) => self.publish(
                next,
                before
                    .map(|section| Patch {
                        before: Some(section),
                        after: None,
                    })
                    .into_iter()
                    .collect(),
                Page::Profiles,
                "Perfil eliminado.",
                cx,
            ),
            Err(error) => self.fail(error),
        }
    }

    fn open_console(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(paths) = self.paths.clone() else {
            return;
        };
        self.menu = None;
        let launcher = self.launcher.clone();
        // IAM web needs no CLI; the other kinds reuse AWS CLI's session.
        let aws = self.aws.clone();
        let browser = self
            .catalog
            .profile(&id)
            .and_then(|profile| profile.browser)
            .or(self.catalog.browser);
        self.work(
            "Abriendo la consola en Firefox…",
            true,
            move |cancel, waiting| {
                crate::console::open_profile(
                    &paths,
                    aws.as_ref(),
                    &id,
                    browser,
                    &launcher,
                    cancel,
                    None,
                    waiting,
                )
            },
            |this, opened, cx| {
                this.refresh_status(cx);
                this.notice = Some(Ok(match opened {
                    crate::console::Opened::Container => {
                        "Firefox abrió la pestaña en su contenedor."
                    }
                    crate::console::Opened::Browser => {
                        "Firefox abrió el acceso de AWS en una pestaña normal."
                    }
                }
                .into()));
            },
            cx,
        );
    }

    fn renew_profile(&mut self, profile: Profile, cx: &mut Context<Self>) {
        let catalog = self.catalog.clone();
        let Some(aws) = self.adapter() else {
            return;
        };
        self.menu = None;
        let browser = profile.browser.or(self.catalog.browser);
        self.work(
            "Iniciando sesión para AWS CLI…",
            true,
            move |cancel, waiting| {
                let login = Login {
                    browser,
                    cancel,
                    waiting,
                };
                // The sso-session is shared: sign in only when AWS says its token is missing or expired.
                aws.check(&catalog, &profile, false, login)
                    .map_err(|error| error.to_string())
            },
            |this, identity, cx| {
                this.notice = Some(Ok(format!(
                    "Perfil verificado: AWS CLI lo usa como {}.",
                    identity.arn
                )));
                this.refresh_status(cx);
            },
            cx,
        );
    }

    fn confirm_delete(&mut self, profile: Profile, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let confirm = window.prompt(
            gpui::PromptLevel::Warning,
            "¿Eliminar el perfil?",
            Some(&profile.alias),
            &["Cancelar", "Eliminar"],
            cx,
        );
        cx.spawn(async move |weak, cx| {
            if confirm.await == Ok(1) {
                let _ = weak.update(cx, |this, cx| {
                    if this.editable() && this.catalog.profile(&profile.id) == Some(&profile) {
                        this.delete_profile(&profile, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn request_close(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(busy) = &self.busy {
            if let Some(cancel) = &busy.cancel {
                cancel.cancel();
            }
            self.closing = true;
            cx.notify();
            false
        } else {
            true
        }
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(busy) = self.busy.as_ref() {
            if let Some(cancel) = &busy.cancel {
                cancel.cancel();
            }
        } else if self.menu.take().is_none() {
            match self.page {
                Page::NewConnection if self.draft.back_to_profile => self.edit_profile(None, cx),
                Page::NewConnection => self.navigate(Page::Connections),
                Page::Organization | Page::Profile => self.navigate(Page::Profiles),
                Page::Profiles if !self.search.read(cx).text.is_empty() => {
                    self.search
                        .update(cx, |input, cx| input.set_text(String::new(), cx));
                }
                _ => {}
            }
        }
    }
}

/// The outcome of adopting the AWS config, for the notice.
#[derive(Default)]
struct Synced {
    catalog: Option<Catalog>,
    connections: usize,
    profiles: usize,
    skipped: Vec<String>,
    error: Option<String>,
    pending: bool,
}

fn imported_message(profiles: usize, connections: usize) -> String {
    let count = |n: usize, one: &str, many: &str| match n {
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    };
    let parts: Vec<_> = [
        (profiles > 0).then(|| count(profiles, "perfil", "perfiles")),
        (connections > 0).then(|| count(connections, "conexión", "conexiones")),
    ]
    .into_iter()
    .flatten()
    .collect();
    let mut message = format!(
        "Grant importó {} desde tu config de AWS.",
        parts.join(" y ")
    );
    if profiles > 0 {
        message.push_str(" Los perfiles están en Sin organizar.");
    }
    message
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Primary {
    Console,
    SignIn,
    Renew,
    Test,
}

impl Primary {
    fn label(self) -> &'static str {
        match self {
            Self::Console => "Abrir consola",
            Self::SignIn => "Iniciar sesión",
            Self::Renew => "Renovar sesión",
            Self::Test => "Probar perfil",
        }
    }
}

/// A readable default name from a portal URL such as
/// `https://acme-prod.awsapps.com/start` → `acme-prod`.
fn portal_name(start_url: &str) -> String {
    url::Url::parse(start_url)
        .ok()
        .and_then(|url| {
            url.host_str()
                .and_then(|host| host.split('.').next())
                .map(str::to_owned)
        })
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Identity Center".into())
}

fn set_profile(catalog: &mut Catalog, profile: Profile) {
    if let Some(previous) = catalog.profiles.iter_mut().find(|old| old.id == profile.id) {
        *previous = profile;
    } else {
        catalog.profiles.push(profile);
    }
}

/// The letter an organization's emblem shows.
fn monogram(name: &str) -> String {
    name.chars()
        .find(|ch| ch.is_alphanumeric())
        .map_or_else(|| "·".into(), |ch| ch.to_uppercase().collect())
}

fn profile_name(account: &Account, role: &str) -> String {
    let name = account.account_name.trim();
    let name = if name.is_empty() {
        &account.account_id
    } else {
        name
    };
    // Role names discovered from AWS are at most 64 characters.
    let limit = 100 - role.chars().count() - 3;
    let name: String = name.chars().take(limit).collect();
    format!("{name} / {role}")
}

fn cli_slug(text: &str, max_len: usize) -> String {
    text.split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .chars()
        .take(max_len)
        .collect::<String>()
        .trim_end_matches('-')
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_name_keeps_the_full_role_and_falls_back_to_account_id() {
        let mut account = Account {
            account_id: "012345678901".into(),
            account_name: " ".into(),
        };
        assert_eq!(
            profile_name(&account, "ReadOnly"),
            "012345678901 / ReadOnly"
        );

        account.account_name = "Á".repeat(90);
        let role = "R".repeat(64);
        let name = profile_name(&account, &role);
        assert_eq!(name.chars().count(), 100);
        assert!(name.ends_with(&format!(" / {role}")));
    }

    #[test]
    fn portal_name_uses_the_first_host_label() {
        assert_eq!(
            portal_name("https://acme-prod.awsapps.com/start"),
            "acme-prod"
        );
        assert_eq!(portal_name("no es url"), "Identity Center");
    }

    #[test]
    fn monogram_takes_the_first_letter() {
        assert_eq!(monogram("xaldigital"), "X");
        assert_eq!(monogram("  ñandú"), "Ñ");
        assert_eq!(monogram("--"), "·");
    }
}
