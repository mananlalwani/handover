use clap::Command;

/// Synthetic CLI definition for the daemon.
///
/// `handoverd` serves without arguments and supports a read-only version query.
/// This definition exists so the
/// section 8 man page renders from code through `clap_mangen`, next to
/// the `handoverctl(1)` page. Keep the summary aligned with
/// `docs/user-guide.md`.
pub fn command() -> Command {
    Command::new("handoverd")
        .version(env!("CARGO_PKG_VERSION"))
        .disable_help_flag(true)
        .about("Handover Android device integration daemon")
        .long_about(
            "Handover Android device integration daemon.\n\n\
            handoverd owns authoritative runtime state for paired Android devices: \
            presence, notifications, media sessions, clipboard, calls, shares, and messaging. \
            It listens on $XDG_RUNTIME_DIR/handover/handoverd.sock. \
            handoverctl and the desktop apps connect, read a snapshot, and rebuild their views.\n\n\
            Without arguments, handoverd starts the service. --version prints the version and exits. \
            It shuts down gracefully on SIGTERM or SIGINT, \
            stopping in-process services and releasing the desktop idle inhibitor.",
        )
        .after_help(
            "Environment: HANDOVER_DISABLE_DESKTOP, HANDOVER_INHIBIT_ON_CONNECT, \
            HANDOVER_CLIPBOARD_MIRROR, HANDOVER_MESSAGING_CACHE, HANDOVER_GMESSAGES_STAGING_DIR. \
            Debug builds also honor HANDOVER_NATIVE_SMOKE_PORT.\n\
            See handoverctl(1) and docs/user-guide.md for sockets, state paths, and troubleshooting.",
        )
}
