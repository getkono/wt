//! Command-line surface (spec §7): the `clap` command tree, global flags,
//! aliases, and dispatch.
//!
//! [`dispatch`] parses `argv`, applies `-C`, validates per-command `--json`
//! support, and routes to the command handlers. Parsing/usage errors map to
//! exit code `2`; `--help`/`--version` render to stdout and exit `0`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use clap::{Args, Parser, Subcommand};
use clap_complete::Shell;

use crate::config::{CreateReflink, SubmoduleSeed};
use crate::cx::Cx;
use crate::error::{Error, Result};
use crate::output::color::ColorChoice;

/// Top-level parsed command line: global flags plus an optional subcommand
/// (no subcommand launches the TUI).
#[derive(Debug, Parser)]
#[command(
    name = "wt",
    version = crate::version::long_version(),
    about = "Git worktree and GitHub PR manager",
    propagate_version = true,
    disable_help_subcommand = true
)]
pub(crate) struct Cli {
    /// Flags accepted by every subcommand.
    #[command(flatten)]
    pub(crate) global: GlobalFlags,
    /// The subcommand to run; `None` launches the TUI.
    #[command(subcommand)]
    pub(crate) command: Option<Command>,
}

/// Flags accepted by every subcommand (spec §7 "Global flags").
#[derive(Debug, Args)]
pub(crate) struct GlobalFlags {
    /// Emit machine-readable JSON (only where the command supports it).
    #[arg(long, global = true)]
    pub(crate) json: bool,
    /// Assume `yes` for every confirmation prompt. Does not bypass the safety
    /// guards that `--force` overrides (dirty worktrees, unpushed work).
    #[arg(short = 'y', long, global = true)]
    pub(crate) yes: bool,
    /// Control ANSI color: `auto` (default), `always`, or `never`.
    #[arg(long, global = true, value_name = "WHEN")]
    pub(crate) color: Option<ColorChoice>,
    /// Never page output (useful for scripting).
    #[arg(long = "no-pager", global = true)]
    pub(crate) no_pager: bool,
    /// Run as if invoked from `<PATH>` (mirrors `git -C`).
    #[arg(short = 'C', long = "directory", global = true, value_name = "PATH")]
    pub(crate) directory: Option<PathBuf>,
    /// Emit additional diagnostics to stderr (stackable, e.g. `-vv`).
    #[arg(short = 'v', long = "verbose", global = true, action = clap::ArgAction::Count)]
    pub(crate) verbose: u8,
}

/// The `wt` subcommands (spec §7).
#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Create a linked worktree from a branch or base ref.
    New(NewArgs),
    /// Switch the branch checked out in the current worktree (syncs with origin).
    #[command(visible_alias = "co")]
    Checkout(CheckoutArgs),
    /// Pull then push the current (or selected) worktree's branch.
    Sync(SyncArgs),
    /// List worktrees.
    #[command(visible_alias = "ls")]
    List(ListArgs),
    /// Navigate to a worktree (prints its path).
    #[command(visible_alias = "sw")]
    Switch(SwitchArgs),
    /// Remove a linked worktree.
    #[command(visible_alias = "rm")]
    Remove(RemoveArgs),
    /// Remove the worktree you are in (keeps the branch).
    Drop(DropArgs),
    /// Bulk-clean merged or stale worktrees.
    Prune(PruneArgs),
    /// Check out a GitHub PR into its own worktree.
    #[command(args_conflicts_with_subcommands = true)]
    Pr(PrArgs),
    /// Create a worktree for a GitHub issue, with a generated branch and brief.
    Issue(IssueArgs),
    /// Detailed status for one or all worktrees.
    Status(StatusArgs),
    /// Print the absolute path of a matching worktree.
    Path(PathArgs),
    /// Print the repository root (primary worktree or bare repo path).
    Root,
    /// Initialize `wt` for the current repository.
    Init(InitArgs),
    /// Read or modify configuration.
    Config(ConfigArgs),
    /// Print a shell completion script.
    Completions(CompletionsArgs),
    /// Print the shell-integration snippet (includes completion wiring).
    #[command(name = "shell-init")]
    ShellInit(ShellInitArgs),
    /// Launch the TUI explicitly.
    #[command(visible_alias = "tui")]
    Ui,
    /// Hidden dynamic-completion helper used by the generated scripts.
    #[command(name = "__complete", hide = true)]
    Complete(CompleteArgs),
}

/// Arguments for `wt new`.
#[derive(Debug, Args)]
pub(crate) struct NewArgs {
    /// Branch to create or check out into a new worktree.
    pub(crate) branch: String,
    /// Base ref for a newly created branch (default: the repo's default branch).
    #[arg(long, value_name = "REF")]
    pub(crate) from: Option<String>,
    /// Set the new branch's upstream tracking ref (default: none; never the base).
    #[arg(long, value_name = "REF", conflicts_with = "no_track")]
    pub(crate) track: Option<String>,
    /// Do not set an upstream for the new branch (the default).
    #[arg(long = "no-track")]
    pub(crate) no_track: bool,
    /// Do not switch into the new worktree.
    #[arg(long = "no-switch")]
    pub(crate) no_switch: bool,
    /// Skip the post-create hook.
    #[arg(long = "no-hooks")]
    pub(crate) no_hooks: bool,
    /// Run `<COMMAND>` in the new worktree once it is fully initialized. `wt`
    /// exits with the command's status. Requires shell integration to also `cd`.
    #[arg(long, value_name = "COMMAND")]
    pub(crate) start: Option<String>,
    /// Override the source worktree for the copy step.
    #[arg(long = "copy-from", value_name = "QUERY")]
    pub(crate) copy_from: Option<String>,
    /// Initialize git submodules after creating the worktree (overrides config).
    #[arg(long = "init-submodules", conflicts_with = "no_init_submodules")]
    pub(crate) init_submodules: bool,
    /// Do not initialize git submodules (overrides `[submodules] init`).
    #[arg(long = "no-init-submodules")]
    pub(crate) no_init_submodules: bool,
    /// Clone submodules from their remotes instead of seeding them from this
    /// repository's local object stores (overrides `[submodules] seed`).
    #[arg(long = "no-seed-submodules")]
    pub(crate) no_seed_submodules: bool,
    /// Copy-on-write clone the new worktree's files from an existing worktree
    /// instead of checking them out (overrides `[create] reflink`). Needs a CoW
    /// filesystem and a source worktree already at the same commit; falls back
    /// to a normal checkout when either is missing.
    #[arg(long, conflicts_with = "no_reflink")]
    pub(crate) reflink: bool,
    /// Always check the new worktree out, never copy-on-write clone it.
    #[arg(long = "no-reflink")]
    pub(crate) no_reflink: bool,
}

impl NewArgs {
    /// Resolves the submodule-init flags to an override for the config policy:
    /// `Some(true)` for `--init-submodules`, `Some(false)` for
    /// `--no-init-submodules`, `None` when neither is given (config decides).
    pub(crate) fn submodule_override(&self) -> Option<bool> {
        submodule_override(self.init_submodules, self.no_init_submodules)
    }

    /// Whether to seed submodules from local object stores, given the configured
    /// strategy. `--no-seed-submodules` turns it off; otherwise config decides.
    pub(crate) fn seed_submodules(&self, configured: SubmoduleSeed) -> bool {
        !self.no_seed_submodules && configured.is_enabled()
    }

    /// Whether to copy-on-write clone the new worktree, given the configured
    /// strategy. `--reflink`/`--no-reflink` win over config; without either,
    /// config decides.
    pub(crate) fn reflink(&self, configured: CreateReflink) -> bool {
        if self.no_reflink {
            return false;
        }
        self.reflink || configured.is_enabled()
    }
}

/// Arguments for `wt checkout`.
#[derive(Debug, Args)]
pub(crate) struct CheckoutArgs {
    /// Branch to check out in this worktree (local, or remote-only via DWIM).
    pub(crate) branch: String,
    /// Do not print the worktree path (no `cd`); print a note to stderr.
    #[arg(long = "no-switch")]
    pub(crate) no_switch: bool,
    /// Discard uncommitted changes and switch anyway.
    #[arg(short = 'f', long)]
    pub(crate) force: bool,
    /// Run `<COMMAND>` in the worktree once the checkout is complete. `wt` exits
    /// with the command's status. Requires shell integration to also `cd`.
    #[arg(long, value_name = "COMMAND")]
    pub(crate) start: Option<String>,
    /// Initialize git submodules after checking out (overrides config).
    #[arg(long = "init-submodules", conflicts_with = "no_init_submodules")]
    pub(crate) init_submodules: bool,
    /// Do not initialize git submodules (overrides `[submodules] init`).
    #[arg(long = "no-init-submodules")]
    pub(crate) no_init_submodules: bool,
}

impl CheckoutArgs {
    /// Resolves the submodule-init flags to an override for the config policy
    /// (see [`NewArgs::submodule_override`]).
    pub(crate) fn submodule_override(&self) -> Option<bool> {
        submodule_override(self.init_submodules, self.no_init_submodules)
    }
}

/// Arguments for `wt sync`.
#[derive(Debug, Args)]
pub(crate) struct SyncArgs {
    /// Worktree or branch query (default: the current worktree). A branch with no
    /// worktree is synced in place by moving its ref (fast-forward / push).
    pub(crate) query: Option<String>,
    /// Sync every worktree.
    #[arg(long)]
    pub(crate) all: bool,
    /// Pull only; do not push local commits.
    #[arg(long = "no-push")]
    pub(crate) no_push: bool,
    /// Initialize git submodules after a fast-forward (overrides config).
    #[arg(long = "init-submodules", conflicts_with = "no_init_submodules")]
    pub(crate) init_submodules: bool,
    /// Do not initialize git submodules (overrides `[submodules] init`).
    #[arg(long = "no-init-submodules")]
    pub(crate) no_init_submodules: bool,
}

impl SyncArgs {
    /// Resolves the submodule-init flags to an override for the config policy
    /// (see [`NewArgs::submodule_override`]).
    pub(crate) fn submodule_override(&self) -> Option<bool> {
        submodule_override(self.init_submodules, self.no_init_submodules)
    }
}

/// Maps the mutually-exclusive `--init-submodules`/`--no-init-submodules` flag
/// pair to an `Option<bool>` override: `Some(true)`, `Some(false)`, or `None`.
fn submodule_override(init: bool, no_init: bool) -> Option<bool> {
    match (init, no_init) {
        (true, _) => Some(true),
        (_, true) => Some(false),
        _ => None,
    }
}

/// Arguments for `wt issue`.
///
/// `wt` proposes a branch and brief and creates the worktree; it does not run a
/// coding agent, so there are no agent-execution flags here (issue #100). The
/// `--model`/`--effort` pair tunes only the short generation step, and matches
/// `wt pr open`'s flags because both drive the same `[agent.generation]`
/// profile.
#[derive(Debug, Clone, Args)]
pub(crate) struct IssueArgs {
    /// GitHub issue number or URL.
    pub(crate) target: String,
    /// Use this branch instead of the generated one.
    #[arg(long, value_name = "NAME")]
    pub(crate) branch: Option<String>,
    /// Base ref for a new branch (default: `origin/HEAD`, then the repo default).
    #[arg(long, value_name = "REF")]
    pub(crate) from: Option<String>,
    /// Use this brief instead of the generated one.
    #[arg(long, value_name = "TEXT")]
    pub(crate) brief: Option<String>,
    /// Model for generating the branch and brief (overrides `agent.generation.model`).
    #[arg(long, value_name = "MODEL")]
    pub(crate) model: Option<String>,
    /// Effort for generating the branch and brief (overrides `agent.generation.effort`).
    #[arg(long, value_name = "LEVEL")]
    pub(crate) effort: Option<String>,
    /// Do not switch into the new worktree.
    #[arg(long = "no-switch")]
    pub(crate) no_switch: bool,
    /// Skip the post_create hook.
    #[arg(long = "no-hooks")]
    pub(crate) no_hooks: bool,
    /// Worktree to copy configured files from (default: the current one).
    #[arg(long = "copy-from", value_name = "QUERY")]
    pub(crate) copy_from: Option<String>,
    /// Initialize git submodules after creating the worktree.
    #[arg(long = "init-submodules", conflicts_with = "no_init_submodules")]
    pub(crate) init_submodules: bool,
    /// Do not initialize git submodules.
    #[arg(long = "no-init-submodules")]
    pub(crate) no_init_submodules: bool,
}

impl IssueArgs {
    /// Resolves the submodule-init flags to an override for the config policy
    /// (see [`NewArgs::submodule_override`]).
    pub(crate) fn submodule_override(&self) -> Option<bool> {
        submodule_override(self.init_submodules, self.no_init_submodules)
    }
}

/// Arguments for `wt list`.
#[derive(Debug, Args)]
pub(crate) struct ListArgs {
    /// Sort field; prefix with `-` for descending (e.g. `-ahead`).
    #[arg(long, value_name = "FIELD")]
    pub(crate) sort: Option<String>,
    /// Non-interactive fuzzy filter by branch/slug/path.
    #[arg(long, value_name = "QUERY")]
    pub(crate) filter: Option<String>,
}

/// Arguments for `wt switch`.
#[derive(Debug, Args)]
pub(crate) struct SwitchArgs {
    /// Worktree query; omit to open the TUI picker.
    pub(crate) query: Option<String>,
    /// Force print-only behavior even inside the shell wrapper.
    #[arg(long = "print-path")]
    pub(crate) print_path: bool,
}

/// Arguments for `wt remove`.
#[derive(Debug, Args)]
pub(crate) struct RemoveArgs {
    /// Worktree query to remove.
    pub(crate) query: String,
    /// Remove even when dirty or with unpushed work (work may be lost).
    #[arg(short = 'f', long)]
    pub(crate) force: bool,
    /// Remove even when the worktree is locked (`git worktree remove --force
    /// --force`). Separate from `--force`, which does not override a lock.
    #[arg(short = 'l', long)]
    pub(crate) locked: bool,
    /// Always keep the local branch.
    #[arg(long = "keep-branch")]
    pub(crate) keep_branch: bool,
    /// Skip the pre-remove hook.
    #[arg(long = "no-hooks")]
    pub(crate) no_hooks: bool,
}

/// Arguments for `wt drop`.
#[derive(Debug, Args)]
pub(crate) struct DropArgs {
    /// Remove even when dirty or with unpushed work (work may be lost).
    #[arg(short = 'f', long)]
    pub(crate) force: bool,
    /// Remove even when the worktree is locked (`git worktree remove --force
    /// --force`). Separate from `--force`, which does not override a lock.
    #[arg(short = 'l', long)]
    pub(crate) locked: bool,
    /// Skip the pre-remove hook.
    #[arg(long = "no-hooks")]
    pub(crate) no_hooks: bool,
}

/// Arguments for `wt prune`.
#[derive(Debug, Clone, Args)]
pub(crate) struct PruneArgs {
    /// Include worktrees (detached ones too) and branches merged into the default
    /// branch (local or its `origin` tracking ref), by ancestry or by content — a
    /// squash or rebase merge counts. A branch whose upstream is gone and that
    /// neither check proves is also merged when its tip is in the head of a pull
    /// request merged into the default branch: that proof asks `gh` for the
    /// branch's merged pull requests and fetches `refs/pull/N/head`, so it uses
    /// the network unless `--no-fetch` is given.
    #[arg(long)]
    pub(crate) merged: bool,
    /// Include worktrees and branches whose upstream is gone, and missing worktrees.
    #[arg(long)]
    pub(crate) gone: bool,
    /// Include branches without a worktree, and detached worktrees, whose every
    /// commit is on a remote or the default branch.
    #[arg(long)]
    pub(crate) pushed: bool,
    /// Include everything deletable without losing work: merged, gone, and pushed
    /// candidates, where a branch counts as safe when its commits are on a remote
    /// or its changes are already in the default branch, or a merged pull request
    /// proves it merged (as for `--merged`, over the network).
    #[arg(short = 'a', long)]
    pub(crate) all: bool,
    /// Also remove locked worktrees (`git worktree remove --force --force`).
    /// Without it they are listed and skipped.
    #[arg(short = 'l', long)]
    pub(crate) locked: bool,
    /// Stay offline: trust the last fetch instead of running
    /// `git fetch --all --prune` first, and skip the merged pull request proof
    /// (its `gh` lookup and `refs/pull/N/head` fetch).
    #[arg(long = "no-fetch")]
    pub(crate) no_fetch: bool,
    /// Report candidates without removing anything.
    #[arg(long = "dry-run")]
    pub(crate) dry_run: bool,
    /// Include dirty worktrees, and remove branches and detached worktrees whose
    /// work exists nowhere else, orphaning those commits (implies `--yes`).
    /// Never overrides a lock or an in-progress rebase, merge, cherry-pick,
    /// revert, or bisect.
    #[arg(short = 'f', long)]
    pub(crate) force: bool,
    /// Remove everything prune can: the same as `--all --force --locked`. Does
    /// not prompt, and uncommitted changes and commits that exist nowhere else
    /// are lost. Preview it with `--dry-run`.
    #[arg(short = 'A', long)]
    pub(crate) purge: bool,
}

impl PruneArgs {
    /// These arguments with `--purge` spelled out as the `--all`, `--force`, and
    /// `--locked` it stands for, so nothing downstream has to know about it.
    pub(crate) fn expanded(&self) -> Self {
        Self {
            all: self.all || self.purge,
            force: self.force || self.purge,
            locked: self.locked || self.purge,
            ..self.clone()
        }
    }

    /// Whether merged candidates are selected (`--merged` or `--all`).
    pub(crate) fn includes_merged(&self) -> bool {
        self.merged || self.all
    }

    /// Whether gone candidates are selected (`--gone` or `--all`).
    pub(crate) fn includes_gone(&self) -> bool {
        self.gone || self.all
    }

    /// Whether pushed branch candidates are selected (`--pushed` or `--all`).
    pub(crate) fn includes_pushed(&self) -> bool {
        self.pushed || self.all
    }

    /// Whether prune must fetch before selecting: a mode that reads remote state
    /// is on (`--gone`, `--pushed`, or `--all`) and `--no-fetch` is not.
    pub(crate) fn needs_fetch(&self) -> bool {
        !self.no_fetch && (self.gone || self.pushed || self.all)
    }
}

/// Arguments for `wt pr`.
#[derive(Debug, Args)]
pub(crate) struct PrArgs {
    /// PR number, URL, or head branch; omit to open the picker.
    pub(crate) target: Option<String>,
    /// Do not switch into the new worktree.
    #[arg(long = "no-switch")]
    pub(crate) no_switch: bool,
    /// Skip the post-create hook.
    #[arg(long = "no-hooks")]
    pub(crate) no_hooks: bool,
    /// Run `<COMMAND>` in the PR worktree once it is fully initialized. `wt` exits
    /// with the command's status. Requires shell integration to also `cd`.
    #[arg(long, value_name = "COMMAND")]
    pub(crate) start: Option<String>,
    /// The `list` sub-form: print open PRs without checking any out.
    #[command(subcommand)]
    pub(crate) sub: Option<PrSub>,
}

/// The `pr` sub-forms (`list`, `open`).
#[derive(Debug, Subcommand)]
pub(crate) enum PrSub {
    /// List open PRs without checking any out.
    List,
    /// Compose and open (create or update) a PR for the current branch.
    Open(PrOpenArgs),
}

/// Arguments for `wt pr open`.
#[derive(Debug, Args)]
pub(crate) struct PrOpenArgs {
    /// PR title. On an interactive terminal it seeds the compose form;
    /// non-interactively (or with the global `-y`) it is used directly.
    #[arg(long)]
    pub(crate) title: Option<String>,
    /// PR body text.
    #[arg(long, conflicts_with = "body_file")]
    pub(crate) body: Option<String>,
    /// Read the PR body from a file (use `-` for stdin).
    #[arg(long = "body-file", conflicts_with = "body")]
    pub(crate) body_file: Option<String>,
    /// Open the PR as a draft (create only).
    #[arg(long)]
    pub(crate) draft: bool,
    /// Draft the title/body with a code agent (Claude), then review before sending.
    #[arg(long)]
    pub(crate) ai: bool,
    /// Model for `--ai` drafting: `opus`, `sonnet`, or `haiku` (overrides
    /// `agent.model`; default `sonnet`).
    #[arg(long, value_name = "MODEL")]
    pub(crate) model: Option<String>,
    /// Effort for `--ai` drafting: `low`, `medium`, or `high` (overrides
    /// `agent.effort`; default `medium`).
    #[arg(long, value_name = "LEVEL")]
    pub(crate) effort: Option<String>,
    /// Override the base/trunk branch to target.
    #[arg(long, value_name = "REF")]
    pub(crate) base: Option<String>,
    /// When a PR already exists for this branch, update it.
    #[arg(long, conflicts_with = "new")]
    pub(crate) update: bool,
    /// When a PR already exists for this branch, create a new one anyway.
    #[arg(long = "new", conflicts_with = "update")]
    pub(crate) new: bool,
}

/// Arguments for `wt status`.
#[derive(Debug, Args)]
pub(crate) struct StatusArgs {
    /// Worktree query (default: the current worktree).
    pub(crate) query: Option<String>,
    /// Report every worktree.
    #[arg(long)]
    pub(crate) all: bool,
}

/// Arguments for `wt path`.
#[derive(Debug, Args)]
pub(crate) struct PathArgs {
    /// Worktree query.
    pub(crate) query: String,
}

/// Arguments for `wt init`.
#[derive(Debug, Args)]
pub(crate) struct InitArgs {
    /// Override the worktree store path template.
    #[arg(long = "path-template", value_name = "TMPL")]
    pub(crate) path_template: Option<String>,
}

/// Arguments for `wt config`.
#[derive(Debug, Args)]
pub(crate) struct ConfigArgs {
    /// The configuration action to perform.
    #[command(subcommand)]
    pub(crate) action: ConfigAction,
    /// Target the global user config instead of the per-repo file.
    #[arg(long, global = true)]
    pub(crate) global: bool,
}

/// The `wt config` actions.
#[derive(Debug, Subcommand)]
pub(crate) enum ConfigAction {
    /// Print the value of a key.
    Get {
        /// The configuration key.
        key: String,
    },
    /// Set a key to a value.
    Set {
        /// The configuration key.
        key: String,
        /// The new value.
        value: String,
    },
    /// List the effective configuration.
    List,
    /// Open the configuration file in the editor.
    Edit,
}

/// Arguments for `wt completions`.
#[derive(Debug, Args)]
pub(crate) struct CompletionsArgs {
    /// The shell to emit a completion script for.
    pub(crate) shell: Shell,
}

/// Arguments for `wt shell-init`.
#[derive(Debug, Args)]
pub(crate) struct ShellInitArgs {
    /// The shell to emit the integration snippet for.
    pub(crate) shell: Shell,
}

/// Arguments for the hidden `wt __complete` helper.
#[derive(Debug, Args)]
pub(crate) struct CompleteArgs {
    /// The kind of candidate to list (`worktrees`, `branches`, `all-branches`,
    /// `pr-numbers`).
    pub(crate) kind: String,
    /// The partial token to complete.
    pub(crate) partial: Option<String>,
}

impl Cli {
    /// Whether the parsed command accepts `--json` (spec §7 table).
    fn command_supports_json(&self) -> bool {
        match &self.command {
            Some(
                Command::New(_)
                | Command::Checkout(_)
                | Command::Sync(_)
                | Command::List(_)
                | Command::Remove(_)
                | Command::Drop(_)
                | Command::Prune(_)
                | Command::Pr(_)
                | Command::Status(_),
            ) => true,
            Some(Command::Config(c)) => matches!(c.action, ConfigAction::List),
            _ => false,
        }
    }

    /// The `--start` command, if the parsed subcommand takes one (issue #89).
    fn start_command(&self) -> Option<&str> {
        match &self.command {
            Some(Command::New(a)) => a.start.as_deref(),
            Some(Command::Checkout(a)) => a.start.as_deref(),
            Some(Command::Pr(a)) => a.start.as_deref(),
            _ => None,
        }
    }

    /// A short label for the parsed command, for diagnostics.
    fn command_label(&self) -> &'static str {
        match &self.command {
            Some(Command::New(_)) => "new",
            Some(Command::Checkout(_)) => "checkout",
            Some(Command::Sync(_)) => "sync",
            Some(Command::List(_)) => "list",
            Some(Command::Switch(_)) => "switch",
            Some(Command::Remove(_)) => "remove",
            Some(Command::Drop(_)) => "drop",
            Some(Command::Prune(_)) => "prune",
            Some(Command::Pr(_)) => "pr",
            Some(Command::Issue(_)) => "issue",
            Some(Command::Status(_)) => "status",
            Some(Command::Path(_)) => "path",
            Some(Command::Root) => "root",
            Some(Command::Init(_)) => "init",
            Some(Command::Config(_)) => "config",
            Some(Command::Completions(_)) => "completions",
            Some(Command::ShellInit(_)) => "shell-init",
            Some(Command::Ui) | None => "ui",
            Some(Command::Complete(_)) => "__complete",
        }
    }
}

/// Parses `args` (excluding `argv[0]`) and routes to the command handler,
/// returning the process exit code.
pub(crate) fn dispatch(args: Vec<String>, cx: &mut Cx) -> Result<u8> {
    let mut argv: Vec<OsString> = Vec::with_capacity(args.len() + 1);
    argv.push(OsString::from("wt"));
    argv.extend(args.into_iter().map(OsString::from));

    let cli = match Cli::try_parse_from(argv) {
        Ok(cli) => cli,
        Err(e) => return report_parse_error(&e, cx),
    };

    if let Some(dir) = cli.global.directory.clone() {
        apply_directory(cx, &dir);
    }
    cx.color_flag = cli.global.color;
    cx.no_pager = cli.global.no_pager;
    cx.verbose = cli.global.verbose;
    cx.assume_yes = cli.global.yes;

    if cli.global.json && !cli.command_supports_json() {
        return Err(Error::usage(format!(
            "--json is not supported by `wt {}`",
            cli.command_label()
        )));
    }
    // Both own stdout: `--json` writes the worktree row there, `--start` hands it
    // to the command it runs. Checked here rather than with clap's
    // `conflicts_with`, which does not see a global `--json` given before the
    // subcommand (`wt --json new b --start cmd`).
    if cli.global.json && cli.start_command().is_some() {
        return Err(Error::usage("--start cannot be combined with --json"));
    }

    route(cli, cx)
}

/// Renders a `clap` parse error: help/version to stdout (exit `0`), usage
/// errors to stderr (exit `2`).
fn report_parse_error(error: &clap::Error, cx: &mut Cx) -> Result<u8> {
    use clap::error::ErrorKind;
    let rendered = error.render().to_string();
    match error.kind() {
        ErrorKind::DisplayHelp
        | ErrorKind::DisplayVersion
        | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
            cx.out.text(&rendered)?;
            Ok(0)
        }
        _ => {
            cx.err.text(&rendered)?;
            Ok(2)
        }
    }
}

/// Resolves `-C` against the current working directory and updates the context.
fn apply_directory(cx: &mut Cx, dir: &Path) {
    cx.cwd = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        cx.cwd.join(dir)
    };
}

/// Routes the parsed command to its handler. Handlers not yet implemented
/// return an "unimplemented" error.
fn route(cli: Cli, cx: &mut Cx) -> Result<u8> {
    let json = cli.global.json;
    match cli.command {
        None | Some(Command::Ui) => crate::commands::switch::launch_picker(cx),
        Some(Command::New(args)) => {
            crate::commands::new::run(cx, &crate::hooks::RealHookRunner, &args, json)
        }
        Some(Command::Checkout(args)) => {
            crate::commands::checkout::run(cx, &crate::hooks::RealHookRunner, &args, json)
        }
        Some(Command::Sync(args)) => crate::commands::sync::run(cx, &args, json),
        Some(Command::List(args)) => crate::commands::list::run(cx, &args, json),
        Some(Command::Switch(args)) => crate::commands::switch::run(cx, &args),
        Some(Command::Remove(args)) => {
            crate::commands::remove::run(cx, &crate::hooks::RealHookRunner, &args, json)
        }
        Some(Command::Drop(args)) => {
            crate::commands::drop::run(cx, &crate::hooks::RealHookRunner, &args, json)
        }
        Some(Command::Prune(args)) => crate::commands::prune::run(cx, &args, json),
        Some(Command::Pr(args)) => {
            crate::commands::pr::run(cx, &crate::hooks::RealHookRunner, &args, json)
        }
        Some(Command::Issue(args)) => {
            crate::commands::issue::run(cx, &crate::hooks::RealHookRunner, &args)
        }
        Some(Command::Status(args)) => crate::commands::status_cmd::run(cx, &args, json),
        Some(Command::Path(args)) => crate::commands::path::run(cx, &args),
        Some(Command::Root) => crate::commands::root::run(cx),
        Some(Command::Init(args)) => crate::commands::init::run(cx, &args),
        Some(Command::Config(args)) => crate::commands::config_cmd::run(cx, &args, json),
        Some(Command::Completions(args)) => crate::commands::completions::run(cx, &args),
        Some(Command::ShellInit(args)) => crate::commands::shell_init::run(cx, &args),
        Some(Command::Complete(args)) => crate::commands::complete::run(cx, &args),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::test_cx;

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| (*s).to_string()).collect()
    }

    fn parse(parts: &[&str]) -> std::result::Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("wt").chain(parts.iter().copied()))
    }

    #[test]
    fn help_renders_to_stdout_exit_zero() {
        let mut t = test_cx(&[], "/tmp");
        let code = dispatch(argv(&["--help"]), &mut t.cx);
        assert_eq!(code.unwrap(), 0);
        assert!(t.out.contents().contains("Usage"));
        assert!(t.err.contents().is_empty());
    }

    #[test]
    fn version_renders_to_stdout_exit_zero() {
        let mut t = test_cx(&[], "/tmp");
        let code = dispatch(argv(&["--version"]), &mut t.cx).unwrap();
        assert_eq!(code, 0);
        assert!(t.out.contents().contains("wt"));
    }

    #[test]
    fn unknown_command_is_usage_error_exit_two() {
        let mut t = test_cx(&[], "/tmp");
        let code = dispatch(argv(&["bogus"]), &mut t.cx).unwrap();
        assert_eq!(code, 2);
        assert!(!t.err.contents().is_empty());
        assert!(t.out.contents().is_empty());
    }

    #[test]
    fn missing_required_arg_is_usage_error() {
        let mut t = test_cx(&[], "/tmp");
        // `new` requires a branch.
        assert_eq!(dispatch(argv(&["new"]), &mut t.cx).unwrap(), 2);
    }

    #[test]
    fn aliases_resolve() {
        assert!(matches!(
            parse(&["ls"]).unwrap().command,
            Some(Command::List(_))
        ));
        assert!(matches!(
            parse(&["sw", "q"]).unwrap().command,
            Some(Command::Switch(_))
        ));
        assert!(matches!(
            parse(&["rm", "q"]).unwrap().command,
            Some(Command::Remove(_))
        ));
        assert!(matches!(
            parse(&["co", "branch"]).unwrap().command,
            Some(Command::Checkout(_))
        ));
        assert!(matches!(
            parse(&["tui"]).unwrap().command,
            Some(Command::Ui)
        ));
    }

    #[test]
    fn checkout_parses_with_flags() {
        let cli = parse(&["checkout", "feature/x", "--no-switch", "--force"]).unwrap();
        match cli.command {
            Some(Command::Checkout(a)) => {
                assert_eq!(a.branch, "feature/x");
                assert!(a.no_switch);
                assert!(a.force);
            }
            _ => panic!("expected checkout"),
        }
        // `checkout` requires a branch.
        let mut t = test_cx(&[], "/tmp");
        assert_eq!(dispatch(argv(&["checkout"]), &mut t.cx).unwrap(), 2);
    }

    #[test]
    fn sync_parses_with_flags() {
        let cli = parse(&["sync", "feature/x", "--all", "--no-push"]).unwrap();
        match cli.command {
            Some(Command::Sync(a)) => {
                assert_eq!(a.query.as_deref(), Some("feature/x"));
                assert!(a.all);
                assert!(a.no_push);
            }
            _ => panic!("expected sync"),
        }
        // No args: the current worktree, push on.
        match parse(&["sync"]).unwrap().command {
            Some(Command::Sync(a)) => {
                assert!(a.query.is_none());
                assert!(!a.all && !a.no_push);
            }
            _ => panic!("expected sync"),
        }
        // The submodule-init flags are mutually exclusive.
        assert!(parse(&["sync", "--init-submodules", "--no-init-submodules"]).is_err());
    }

    #[test]
    fn no_subcommand_is_tui() {
        assert!(parse(&[]).unwrap().command.is_none());
    }

    #[test]
    fn remove_locked_is_its_own_opt_in() {
        // Issue #126: `--locked` overrides a lock, separately from `--force`.
        let remove = |args: &[&str]| match parse(args).unwrap().command {
            Some(Command::Remove(a)) => a,
            _ => panic!("expected remove for {args:?}"),
        };
        let locked = remove(&["remove", "x", "--locked"]);
        assert!(locked.locked && !locked.force);
        assert!(!remove(&["remove", "x", "--force"]).locked);
    }

    #[test]
    fn drop_parses_with_flags_and_takes_no_query() {
        let cli = parse(&["drop", "--force", "--no-hooks"]).unwrap();
        match cli.command {
            Some(Command::Drop(a)) => {
                assert!(a.force);
                assert!(a.no_hooks);
                assert!(!a.locked);
            }
            _ => panic!("expected drop"),
        }
        match parse(&["drop", "--locked"]).unwrap().command {
            Some(Command::Drop(a)) => assert!(a.locked && !a.force),
            _ => panic!("expected drop"),
        }
        // Bare `drop` is valid (no positional query).
        assert!(matches!(
            parse(&["drop"]).unwrap().command,
            Some(Command::Drop(_))
        ));
        // `drop` takes no positional argument.
        assert!(parse(&["drop", "somequery"]).is_err());
    }

    #[test]
    fn prune_all_parses_short_and_long() {
        for flag in ["-a", "--all"] {
            match parse(&["prune", flag]).unwrap().command {
                Some(Command::Prune(a)) => {
                    assert!(a.all);
                    assert!(a.includes_merged() && a.includes_gone() && a.includes_pushed());
                    assert!(a.needs_fetch());
                }
                _ => panic!("expected prune for {flag}"),
            }
        }
        // `--all` alongside a mode flag is redundant, not an error.
        assert!(parse(&["prune", "-a", "--merged"]).is_ok());
        // A single mode flag selects only that mode.
        match parse(&["prune", "--gone"]).unwrap().command {
            Some(Command::Prune(a)) => {
                assert!(!a.includes_merged());
                assert!(a.includes_gone());
                assert!(!a.includes_pushed());
            }
            _ => panic!("expected prune"),
        }
    }

    #[test]
    fn prune_pushed_and_no_fetch_parse() {
        let prune = |args: &[&str]| match parse(args).unwrap().command {
            Some(Command::Prune(a)) => a,
            _ => panic!("expected prune for {args:?}"),
        };
        let pushed = prune(&["prune", "--pushed"]);
        assert!(pushed.includes_pushed());
        assert!(!pushed.includes_merged() && !pushed.includes_gone());
        // Remote-reading modes fetch unless told not to. `--merged` runs no
        // `git fetch --all`, though its merged pull request proof still uses the
        // network unless `--no-fetch` is given.
        assert!(pushed.needs_fetch());
        assert!(prune(&["prune", "--gone"]).needs_fetch());
        assert!(!prune(&["prune", "--merged"]).needs_fetch());
        assert!(!prune(&["prune", "--all", "--no-fetch"]).needs_fetch());
        assert!(!prune(&["prune", "--pushed", "--no-fetch"]).needs_fetch());
        // `--locked` is its own opt-in, separate from `--force`.
        let locked = prune(&["prune", "-a", "--locked"]);
        assert!(locked.locked && !locked.force);
        assert!(!prune(&["prune", "-a"]).locked);
    }

    #[test]
    fn force_and_locked_have_short_forms() {
        // (force, locked) as parsed.
        let flags = |args: &[&str]| match parse(args).unwrap().command {
            Some(Command::Remove(a)) => (a.force, a.locked),
            Some(Command::Drop(a)) => (a.force, a.locked),
            Some(Command::Prune(a)) => (a.force, a.locked),
            _ => panic!("unexpected command for {args:?}"),
        };
        for base in [&["remove", "x"][..], &["drop"], &["prune", "-a"]] {
            let with = |flag| flags(&[base, &[flag]].concat());
            // Neither override implies the other.
            assert_eq!(with("-f"), (true, false), "{base:?}");
            assert_eq!(with("-l"), (false, true), "{base:?}");
            assert_eq!(with("-fl"), (true, true), "{base:?}");
            assert_eq!(flags(base), (false, false), "{base:?}");
        }
        match parse(&["checkout", "x", "-f"]).unwrap().command {
            Some(Command::Checkout(a)) => assert!(a.force),
            _ => panic!("expected checkout"),
        }
    }

    #[test]
    fn prune_purge_expands_to_all_force_and_locked() {
        let prune = |args: &[&str]| match parse(args).unwrap().command {
            Some(Command::Prune(a)) => a.expanded(),
            _ => panic!("expected prune for {args:?}"),
        };
        for args in [
            &["prune", "-A"][..],
            &["prune", "--purge"],
            &["prune", "-afl"],
        ] {
            let a = prune(args);
            assert!(a.all && a.force && a.locked, "{args:?}");
            assert!(!a.dry_run && !a.no_fetch, "{args:?}");
        }
        // The other flags survive the expansion.
        let a = prune(&["prune", "-A", "--dry-run", "--no-fetch"]);
        assert!(a.all && a.dry_run && a.no_fetch);
        // Without it, expansion turns nothing on.
        let a = prune(&["prune", "-a"]);
        assert!(a.all && !a.force && !a.locked);
        let a = prune(&["prune", "-f"]);
        assert!(!a.all && a.force && !a.locked);
        let a = prune(&["prune", "-l"]);
        assert!(!a.all && !a.force && a.locked);
    }

    #[test]
    fn pr_forms_parse_distinctly() {
        // `pr list` -> the list sub-form.
        let cli = parse(&["pr", "list"]).unwrap();
        match cli.command {
            Some(Command::Pr(a)) => {
                assert!(a.target.is_none());
                assert!(matches!(a.sub, Some(PrSub::List)));
            }
            _ => panic!("expected pr"),
        }
        // `pr 123` -> a checkout target.
        let cli = parse(&["pr", "123"]).unwrap();
        match cli.command {
            Some(Command::Pr(a)) => {
                assert_eq!(a.target.as_deref(), Some("123"));
                assert!(a.sub.is_none());
            }
            _ => panic!("expected pr"),
        }
        // `pr` -> picker (no target, no sub).
        let cli = parse(&["pr"]).unwrap();
        match cli.command {
            Some(Command::Pr(a)) => {
                assert!(a.target.is_none() && a.sub.is_none());
            }
            _ => panic!("expected pr"),
        }
        // `pr open --title X --draft --ai --model opus --effort high` -> the open
        // sub-form with its flags, including the model/effort overrides.
        let cli = parse(&[
            "pr", "open", "--title", "X", "--draft", "--ai", "--model", "opus", "--effort", "high",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Pr(a)) => match a.sub {
                Some(PrSub::Open(o)) => {
                    assert_eq!(o.title.as_deref(), Some("X"));
                    assert!(o.draft);
                    assert!(o.ai);
                    assert_eq!(o.model.as_deref(), Some("opus"));
                    assert_eq!(o.effort.as_deref(), Some("high"));
                    assert!(!o.update && !o.new);
                }
                _ => panic!("expected pr open"),
            },
            _ => panic!("expected pr"),
        }
        // `--update` and `--new` are mutually exclusive.
        assert!(parse(&["pr", "open", "--update", "--new"]).is_err());
        // `--body` and `--body-file` are mutually exclusive.
        assert!(parse(&["pr", "open", "--body", "b", "--body-file", "f"]).is_err());
    }

    #[test]
    fn global_flags_parse_before_and_after_subcommand() {
        assert!(parse(&["--json", "list"]).unwrap().global.json);
        assert!(parse(&["list", "--json"]).unwrap().global.json);
        let cli = parse(&["-C", "/repo", "status"]).unwrap();
        assert_eq!(cli.global.directory.as_deref(), Some(Path::new("/repo")));
        assert_eq!(parse(&["-vv", "list"]).unwrap().global.verbose, 2);
        assert_eq!(
            parse(&["--color", "never", "list"]).unwrap().global.color,
            Some(ColorChoice::Never)
        );
        assert!(parse(&["-y", "prune"]).unwrap().global.yes);
        assert!(parse(&["prune", "--yes"]).unwrap().global.yes);
        assert!(!parse(&["prune"]).unwrap().global.yes);
    }

    #[test]
    fn start_takes_the_whole_command_as_one_value() {
        // The command keeps its own flags; `--no-switch` still binds to `wt`.
        let cli = parse(&["new", "b", "--start", "claude --plan", "--no-switch"]).unwrap();
        let Some(Command::New(args)) = cli.command else {
            panic!("expected new")
        };
        assert_eq!(args.start.as_deref(), Some("claude --plan"));
        assert!(args.no_switch);
    }

    /// `--json` writes the worktree row to stdout; `--start` hands stdout to the
    /// command it runs. Rejected whichever side of the subcommand `--json` is on.
    #[test]
    fn start_is_rejected_with_json() {
        for args in [
            vec!["new", "b", "--start", "claude", "--json"],
            vec!["--json", "new", "b", "--start", "claude"],
            vec!["--json", "checkout", "b", "--start", "claude"],
            vec!["--json", "pr", "7", "--start", "claude"],
        ] {
            let mut t = test_cx(&[], "/tmp");
            let code = crate::run(argv(&args), &mut t.cx);
            assert_eq!(code, 2, "expected usage error for {args:?}");
            assert!(
                t.err.contents().contains("--start cannot be combined"),
                "{}",
                t.err.contents()
            );
        }
    }

    #[test]
    fn yes_flag_reaches_cx_through_dispatch() {
        let mut t = test_cx(&[], "/tmp");
        assert!(!t.cx.assume_yes);
        // `root` outside a repo fails, but dispatch has already applied the
        // global flags by then.
        let _ = super::dispatch(argv(&["-y", "root"]), &mut t.cx);
        assert!(t.cx.assume_yes);
    }

    #[test]
    fn json_rejected_for_unsupported_commands() {
        for cmd in [
            vec!["switch", "q"],
            vec!["path", "q"],
            vec!["root"],
            vec!["init"],
            vec!["completions", "bash"],
            vec!["shell-init", "bash"],
            vec!["ui"],
        ] {
            let mut t = test_cx(&[], "/tmp");
            let mut a = vec!["--json"];
            a.extend(cmd.iter().copied());
            // Go through `run` so the error is mapped to an exit code and
            // reported on stderr.
            let code = crate::run(argv(&a), &mut t.cx);
            assert_eq!(code, 2, "expected --json rejected for {cmd:?}");
            assert!(t.err.contents().contains("--json is not supported"));
        }
    }

    #[test]
    fn json_accepted_for_supported_commands() {
        // These pass json validation and reach their handler. Run from a
        // non-repo dir so repo-scoped handlers fail with NotInRepo and stubs
        // with Operation; either way the error is not a usage (--json) error.
        for cmd in [
            vec!["list"],
            vec!["status"],
            vec!["new", "b"],
            vec!["checkout", "b"],
            vec!["sync"],
            vec!["remove", "q"],
            vec!["drop"],
            vec!["prune", "--merged"],
            vec!["pr", "list"],
            vec!["config", "list"],
        ] {
            let mut t = test_cx(&[], "/tmp");
            let mut a = vec!["--json"];
            a.extend(cmd.iter().copied());
            let err = dispatch(argv(&a), &mut t.cx).unwrap_err();
            assert!(
                !matches!(err, Error::Usage(_)),
                "expected --json accepted for {cmd:?}, got usage error {err:?}"
            );
        }
    }

    #[test]
    fn config_get_rejects_json_but_list_accepts() {
        let mut t = test_cx(&[], "/tmp");
        assert_eq!(
            crate::run(argv(&["--json", "config", "get", "k"]), &mut t.cx),
            2
        );
        // `config list` accepts --json (reaches the handler, which fails with
        // NotInRepo from a non-repo dir — not a usage/--json rejection).
        let mut t2 = test_cx(&[], "/tmp");
        let err = dispatch(argv(&["--json", "config", "list"]), &mut t2.cx).unwrap_err();
        assert!(!matches!(err, Error::Usage(_)));
    }

    #[test]
    fn directory_flag_updates_cwd() {
        let mut t = test_cx(&[], "/start");
        // Relative path is joined onto the current cwd.
        let _ = dispatch(argv(&["-C", "sub", "root"]), &mut t.cx);
        assert_eq!(t.cx.cwd, PathBuf::from("/start/sub"));
        // Absolute path replaces it.
        let mut t = test_cx(&[], "/start");
        let _ = dispatch(argv(&["-C", "/abs", "root"]), &mut t.cx);
        assert_eq!(t.cx.cwd, PathBuf::from("/abs"));
    }

    #[cfg(feature = "tui")]
    #[test]
    fn repo_scoped_commands_fail_outside_a_repo() {
        // From a non-repo dir, switch/ui (TUI) and the no-subcommand launch all
        // fail at repository discovery (NotInRepo, exit 1) before any terminal I/O.
        for parts in [vec!["switch"], vec!["ui"], vec![]] {
            let mut t = test_cx(&[], "/tmp");
            let err = dispatch(argv(&parts), &mut t.cx).unwrap_err();
            assert!(matches!(err, Error::NotInRepo), "for {parts:?}");
        }
    }
}
