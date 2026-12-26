// The typed-site vocabulary, shared by every crate: see `lint/site.rs`.
include!("../../lint/site.rs");

/// Sites that raise no card.
#[derive(Clone, Copy)]
pub(crate) enum Silent {
    /// The editor spawned on a prompt draft, for the `C-x C-e` hatch: the
    /// user's own choice of program, run with the draft file as its argument.
    /// It raises no card: a UI action on a file the harness made for it, not
    /// turn-time model I/O.
    EditorCompose,
    /// The `USER` and `HOME` the prompt's `Host` section reports: host truths
    /// by definition, so no shell overlay applies.  It raises no card: it
    /// reads variables, not objects.
    HostSection,
    /// The one HTTPS client the genai transport and the model listing share.
    /// It raises no card: per-turn machinery carrying the conversation to the
    /// provider, which the transcript already is, so a card here would card
    /// the transcript's own delivery.
    ProviderClient,
    /// A client for the one-shot fetch of the public model catalogue: prices
    /// and context windows, no session data either way.  It raises no card:
    /// startup bookkeeping, not turn-time model I/O.
    PricingClient,
    /// The loopback port the authorize page redirects back to: 1455 by
    /// convention, else any free one, so only the port may vary.  It raises no
    /// card: sign-in machinery the user started, on this machine only, with no
    /// turn running to card it; the browser handoff beside it is silent on the
    /// same ground.
    CallbackListener,
    /// The platform browser, opened on the OAuth authorize URL with `open`.
    /// It raises no card: not turn-time data I/O.
    #[cfg(target_os = "macos")]
    BrowserLaunch,
    /// The platform browser, opened on the OAuth authorize URL with
    /// `xdg-open`.  It raises no card: not turn-time data I/O.
    #[cfg(target_os = "linux")]
    BrowserLaunchLinux,
    /// The client every login flow and token refresh talks to the issuer's
    /// endpoints with.  It raises no card: sign-in machinery the user started,
    /// carrying credentials and no session data, silent on the same ground as
    /// [`Self::CallbackListener`].
    OauthClient,
    /// The user's `--file` prompt path. It raises no card: the model neither
    /// names nor reads the file.
    CliArgument,
    /// A folder the user chose to share, read under the user's own authority
    /// to admit it before any grant exists.  It raises no card: no model named it.
    #[cfg(feature = "vm")]
    SharedFolder,
    /// The mode of a run's own socket, in the folder that only its user enters.
    #[cfg(unix)]
    SocketMode,
    /// This binary again, as an exarchate with `--serve`.  It raises no card: the user's own
    /// command, before any agent.
    Start,
    /// The null device, where the stdin and stdout of a served exarchate go.  It raises no card:
    /// nothing is read from it, and nothing kept.
    Null,
    /// logind's word on whether a user's processes outlive their login, for `exarch --detach`.
    #[cfg(target_os = "linux")]
    Logind,
    /// The program that reaches a place, as the user's own `config.ral` declares it, and its
    /// end.  It raises no card: the harness runs it, and no model names it.
    #[cfg(unix)]
    PlaceLink,
    /// This binary again, as the engine that a keeper keeps.
    #[cfg(target_os = "linux")]
    PlaceEngine,
    /// What the kernel says of this machine and its processes, for a keeper.  It raises no
    /// card: no model named it, and nothing of it reaches one.
    #[cfg(target_os = "linux")]
    PlaceProc,
    /// The file an export is written to, as the user named it: `exarch export
    /// --out`, or the argument of the TUI's `/export`.  It raises no card: no
    /// model named it, and the user's own command is nothing a grant judges.
    ExportDestination,
    /// Each name of the cwd becomes part of the readable half of a project's
    /// slug, read as text where it is not UTF-8.  The half is for a person
    /// scanning a listing, and the hash beside it carries identity.  It reads
    /// names in hand and opens no object, so it raises no card.
    ProjectSlug,
}

impl Site for Silent {}
