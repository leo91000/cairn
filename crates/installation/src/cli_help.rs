//! Local help must run before services, runtime workers or privileged setup.
use cairn_installation::error::{Error, Result};

struct Command {
    usage: &'static str,
    description: &'static str,
    details: &'static str,
}

impl Command {
    fn name(&self) -> &str {
        self.usage
            .split_once(' ')
            .map_or(self.usage, |(name, _)| name)
    }
}

fn lookup(name: &str) -> Option<&'static Command> {
    COMMANDS
        .iter()
        .chain(RUNTIME)
        .find(|command| command.name() == name)
}

const COMMANDS: &[Command] = &[
    Command {
        usage: "serve",
        description: "Start the installation server (the default command).",
        details: "Configuration comes from the environment, optionally overridden by CAIRN_CONFIG.\nCommon settings: HOST, PORT, DATA_DIR, AGENT_HOME, WORKSPACE_ROOTS and PUBLIC_URL.\nSee docs/PRODUCTION-CAIRN-SETUP.md for installation and deployment options.",
    },
    Command {
        usage: "claim",
        description: "Link this installation to its owner through Beacon.",
        details: "Displays a verification URL and device code. Complete the claim in your browser.\nCAIRN_BEACON_ORIGIN selects Beacon; CAIRN_INSTALLATION_NAME sets the display name.",
    },
    Command {
        usage: "rotate-token",
        description: "Rotate the installation's relay credential.",
        details: "Restart the installation manager afterwards to use its new identity.",
    },
    Command {
        usage: "node-enroll <manager-https-origin> <private-node-directory>",
        description: "Enroll an execution node with an installation.",
        details: "Reads the enrollment code from stdin. Copy the code from the installation's node\nsetup, then supply it to this command. Uses the manager's HTTPS origin and stores\nthe node identity in the private directory.",
    },
    Command {
        usage: "node-daemon <private-node-directory>",
        description: "Run an enrolled node and its managed runtime.",
        details: "Uses the identity in the private node directory. Runs until stopped.",
    },
    Command {
        usage: "node-connect <private-node-directory>",
        description: "Connect an enrolled node to its manager.",
        details: "Uses the identity in the private node directory. Runs until stopped.",
    },
    Command {
        usage: "chat [coding-agent-executable]",
        description: "Run a coding agent from a JSON execution plan on stdin.",
        details: "Consumes one execution plan from stdin. The optional executable overrides the\nplan's coding agent binary. Normally started by Cairn, inside a conversation.",
    },
    Command {
        usage: "plugin <package> <command> [arguments]",
        description: "Discover and use plugins granted to the current agent.",
        details: PLUGIN_HELP,
    },
    Command {
        usage: "version",
        description: "Print the Cairn version.",
        details: "Aliases: cairn --version, cairn -V.",
    },
];

const RUNTIME: &[Command] = &[
    Command {
        usage: "guest",
        description: "Run the VM guest service.",
        details: "Started by the managed VM runtime.",
    },
    Command {
        usage: "native-controller",
        description: "Run the native execution controller.",
        details: "Started by the node runtime; requires its storage and execution environment.",
    },
    Command {
        usage: "native-enclave",
        description: "Run a native conversation enclave.",
        details: "Started by the native controller; requires its managed namespace and execution plan.",
    },
    Command {
        usage: "native-docker",
        description: "Prepare the native Docker environment.",
        details: "Used by the native runtime. May create or start managed Docker resources.",
    },
    Command {
        usage: "native-administrator-docker",
        description: "Supervise managed administrator Docker.",
        details: "Used by the native runtime in one managed execution attempt.",
    },
    Command {
        usage: "native-administrator-docker-ready",
        description: "Wait for managed administrator Docker readiness.",
        details: "Used by the native runtime in one managed execution attempt.",
    },
    Command {
        usage: "native-docker-stop",
        description: "Request graceful shutdown of managed Docker containers.",
        details: "Used by the native runtime in one managed execution attempt.",
    },
    Command {
        usage: "native-administrator-daemon <dockerd-options>",
        description: "Run managed Docker in its private network namespace.",
        details: "Started by the administrator Docker supervisor before creating runtime threads.",
    },
    Command {
        usage: "native-docker-reset",
        description: "Reset the managed native Docker environment.",
        details: "Used for runtime recovery. Changes managed Docker resources.",
    },
    Command {
        usage: "native-pool-migrate <plan|prepare|commit|seal|switch|rollback|check> <state> [...]",
        description: "Move native environments to another data pool offline.",
        details: "Used by native-host.py migrate-pool while the node is stopped. Rewrites quota\nrecords; never run it while the native controller is running.",
    },
    Command {
        usage: "native-disk-measure <directory> [<write-seconds>]",
        description: "Measure a disk for proportional native sharing.",
        details: "Loads the disk holding the directory for about 40 seconds and prints the\ndiskShare setting for /etc/cairn/native-io.json. Run it on an idle node.",
    },
    Command {
        usage: "native-watchdog <lease-file> <attempt>",
        description: "Watch a native execution lease.",
        details: "Started by the native controller for one execution attempt.",
    },
    Command {
        usage: "native-launch <property-list> <socket>",
        description: "Submit a native execution to launchd.",
        details: "Started by the native controller on macOS for one execution attempt.",
    },
    Command {
        usage: "native-attach <job-directory>",
        description: "Run a native execution inside its launchd job.",
        details: "Started by launchd on macOS for one execution attempt.",
    },
    Command {
        usage: "toolkit-env",
        description: "Print the resolved toolkit environment as JSON.",
        details: "Used by the runtime. Output can contain sensitive environment values; do not\ncopy it into conversation history or logs.",
    },
    Command {
        usage: "mcp-stdio-allowlist <selection-file> <executable> [arguments]",
        description: "Run an MCP command with a selected tool list.",
        details: "Used by the execution adapter. Mediates newline-delimited JSON-RPC on stdin and stdout.",
    },
    Command {
        usage: "runner-broker",
        description: "Run the execution broker.",
        details: "Started by the managed runtime; requires its broker configuration.",
    },
    Command {
        usage: "runner-client <runner-id>",
        description: "Connect to a managed runner.",
        details: "Used by the runtime for the selected runner.",
    },
    Command {
        usage: "environment-entry",
        description: "Run the admitted execution environment.",
        details: "Started by a controller with a private control channel.",
    },
    Command {
        usage: "background-job-helper",
        description: "Supervise one managed background job.",
        details: "Started inside an execution environment with a private control socket.",
    },
    Command {
        usage: "codex-service <socket-path>",
        description: "Run the resident Codex service on a local socket.",
        details: "Requires the managed CODEX_HOME and installation configuration.",
    },
    Command {
        usage: "supervise <executable> [arguments]",
        description: "Supervise a managed subprocess.",
        details: "Started by Cairn with a private control socket on file descriptor 3.",
    },
    Command {
        usage: "plugin-worker",
        description: "Run the isolated plugin worker protocol.",
        details: "Private stdin/stdout protocol. Started by Cairn; not an interactive command.",
    },
    Command {
        usage: "mcp-code-worker",
        description: "Run the isolated MCP code worker protocol.",
        details: "Private stdin/stdout protocol. Started by Cairn; not an interactive command.",
    },
    Command {
        usage: "browser-mcp",
        description: "Run the managed Patchright browser MCP server for an active conversation.",
        details: "Started by the coding agent inside a Cairn conversation when browser access is enabled.\nSpeaks MCP over stdin/stdout and synchronizes the agent's encrypted browser profile.",
    },
    Command {
        usage: "antigravity-hook <policy-path>",
        description: "Decide one Antigravity tool call for Cairn's hook policy.",
        details: "Run by the Antigravity CLI before each tool call; not an interactive command.",
    },
];

const PLUGIN_HELP: &str = "Usage:
  cairn plugin --list
  cairn plugin <package> --help
  cairn plugin <package> <command> --help
  cairn plugin <package> <command> [arguments]

Discovery:
  --list                 List packages with commands granted to this agent.
  <package> --help        Show granted commands and their descriptions.
  <command> --help        Show arguments, required values and output format.
  -h, --help             Show help without running a plugin command.

Examples (inside an active Cairn conversation):
  cairn plugin --list
  cairn plugin onepassword --help
  cairn plugin onepassword accounts
  cairn plugin onepassword read --help

File transfers (for packages with file access):
  cairn plugin <package> --upload <instance> <source-path>
  cairn plugin <package> --download <instance> <handle> <new-path>
  cairn plugin <package> --delete-file <instance> <handle>
  Uploads accept regular files up to 40 MB. Downloads create a new private file.

Package discovery and commands require an active Cairn conversation. Grants are
checked live; help lists command availability, not permission for every resource.
Commands returning secret output belong in a pipe or script memory, never in conversation logs.
An unavailable channel is an access check failure, not proof a command is absent.";

fn unknown() -> Error {
    Error::bad("Unknown command or help topic. Run 'cairn --help' for available commands.")
}

/// Normalize `help COMMAND` while rejecting malformed requests before any effects.
pub fn normalize(mut args: Vec<String>) -> Result<Vec<String>> {
    if args.first().is_none_or(|arg| arg != "help") {
        return Ok(args);
    }
    args.remove(0);
    if args.is_empty() {
        return Ok(vec!["--help".into()]);
    }
    if lookup(&args[0]).is_none() || args.len() > if args[0] == "plugin" { 3 } else { 1 } {
        return Err(unknown());
    }
    args.push("--help".into());
    Ok(args)
}

pub fn render(args: &[String]) -> Result<Option<String>> {
    let Some(mode) = args.first() else {
        return Ok(None);
    };
    if ["-h", "--help"].contains(&mode.as_str()) {
        if args.len() != 1 {
            return Err(unknown());
        }
        return Ok(Some(general()));
    }
    let transfer_help = mode == "plugin"
        && args.len() == 4
        && ["--upload", "--download", "--delete-file"].contains(&args[2].as_str())
        && ["--help", "-h"].contains(&args[3].as_str());
    let list_help = mode == "plugin"
        && args.len() == 3
        && args[1] == "--list"
        && ["--help", "-h"].contains(&args[2].as_str());
    if transfer_help || list_help {
        return Ok(Some(format!("{PLUGIN_HELP}\n")));
    }
    // `supervise` forwards its remaining words to the executable; a child's
    // --help must not become help for Cairn. Plugins have their own value-aware parser.
    let help_words = if mode == "plugin" || mode == "supervise" {
        &args[1..args.len().min(2)]
    } else if mode == "mcp-stdio-allowlist" {
        &args[1..args.len().min(3)]
    } else {
        &args[1..]
    };
    let local_help = (mode == "plugin" && args.len() == 1)
        || help_words
            .iter()
            .any(|arg| ["-h", "--help"].contains(&arg.as_str()));
    if !local_help {
        return Ok(None);
    }
    if mode == "plugin" && args.len() > 2 {
        return Err(unknown());
    }
    let command = lookup(mode).ok_or_else(unknown)?;
    if mode == "plugin" {
        return Ok(Some(format!(
            "{}\n\n{}\n",
            command.description, command.details
        )));
    }
    Ok(Some(format!(
        "{}\n\nUsage:\n  cairn {}\n\n{}\n\nHelp: cairn help [command]\n",
        command.description, command.usage, command.details,
    )))
}

fn general() -> String {
    let mut output = format!(
        "Cairn {} — conversations, scheduled work and execution nodes\n\nUsage:\n  cairn [command]\n  cairn help [command]\n  cairn <command> --help\n\nCommands:\n",
        env!("CARGO_PKG_VERSION"),
    );
    for command in COMMANDS {
        output.push_str(&format!(
            "  {:20} {}\n",
            command.name(),
            command.description
        ));
    }
    output.push_str("\nOptions:\n  -h, --help           Print help and exit successfully.\n  -V, --version        Print the version and exit.\n\nExamples:\n  cairn serve\n  cairn claim\n  cairn plugin --list\n  cairn help plugin\n\nRuntime commands (normally started by Cairn):\n");
    for command in RUNTIME {
        output.push_str(&format!(
            "  {:20} {}\n",
            command.name(),
            command.description
        ));
    }
    output.push_str("\nRun 'cairn help <command>' for arguments and requirements.\nHelp prints documentation only; it does not start services or read secrets.\n");
    output
}
