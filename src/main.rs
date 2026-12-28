use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Args, Parser, Subcommand};
use unask::{Certificate, Error, Limits, Program, Stats, Transcript, Value, compile_with};

#[derive(Parser)]
#[command(version, about = "Synthesize and run finite Unask plans")]
struct Cli {
    #[command(subcommand)]
    command: Command,
    #[arg(long, global = true, default_value_t = Limits::default().max_worlds, help = "Limit world and finite domain enumeration")]
    max_worlds: usize,
    #[arg(long, global = true, default_value_t = Limits::default().max_tables, help = "Limit sender table combinations")]
    max_tables: usize,
    #[arg(long, global = true, default_value_t = Limits::default().max_states, help = "Limit total decision states explored")]
    max_states: usize,
    #[arg(
        long,
        global = true,
        help = "Time limit for compilation or verification in milliseconds"
    )]
    timeout_ms: Option<u64>,
}

#[derive(Args)]
struct File {
    #[arg(help = "Unask source file, or - for stdin")]
    file: PathBuf,
    #[arg(
        short,
        long,
        help = "Select the entry plan (default: main or the last plan)"
    )]
    plan: Option<String>,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Print the optimal tree or write a self-contained JSON certificate")]
    Compile {
        #[command(flatten)]
        source: File,
        #[arg(
            short,
            long,
            value_name = "FILE",
            help = "Write the compiled certificate to FILE"
        )]
        output: Option<PathBuf>,
        #[arg(
            long,
            conflicts_with = "output",
            help = "Print the compiled certificate as JSON"
        )]
        json: bool,
        #[arg(long, help = "Show search counts on stderr")]
        stats: bool,
    },
    #[command(about = "Check feasibility and report optimal cost and search counts")]
    Check {
        #[command(flatten)]
        source: File,
    },
    #[command(
        about = "Run an invented sender using only its declared inputs",
        long_about = "Read one JSON array from stdin in the sender's input order, including any private draws. Write only the public reply as JSON.",
        after_help = "Example:\n  unask compile examples/encore.unask -o encore.json\n  echo '[3,true]' | unask send encore.json cue | unask run encore.json --interactive"
    )]
    Send {
        #[arg(help = "Unask source or compiled certificate")]
        file: PathBuf,
        #[arg(help = "Name of the invented sender")]
        sender: String,
        #[arg(short, long, help = "Select the entry plan")]
        plan: Option<String>,
    },
    #[command(
        about = "Execute source or a compiled certificate",
        after_help = "Examples:\n  unask run examples/speaker.unask 'vote=[true,false,true]' --trace\n  unask run examples/encore.unask veto=3\n  unask run examples/seats.unask --world '{\"s\":{\"row\":0,\"col\":1}}'\n  unask run examples/speaker.unask --interactive"
    )]
    Run {
        #[command(flatten)]
        source: File,
        #[arg(
            value_name = "NAME=VALUE",
            help = "Hidden input or fixed draw (JSON value or enum member). Omitted draws are sampled privately"
        )]
        inputs: Vec<String>,
        #[arg(
            long,
            value_name = "JSON",
            help = "Private input object, @file or - for stdin"
        )]
        world: Option<String>,
        #[arg(short, long, conflicts_with_all = ["world", "inputs"], help = "Answer public questions on stdin without providing a world")]
        interactive: bool,
        #[arg(long, help = "Show the public questions, replies, result and cost")]
        trace: bool,
        #[arg(
            long,
            conflicts_with = "trace",
            help = "Print the public transcript as JSON"
        )]
        json: bool,
    },
    #[command(about = "Replay every split and leaf of a compiled certificate")]
    Verify {
        file: PathBuf,
        #[arg(long, help = "Require an exact match with this source file")]
        source: Option<PathBuf>,
        #[arg(short, long, help = "Require this entry plan")]
        plan: Option<String>,
        #[arg(long, help = "Repeat synthesis to rule out cheaper trees")]
        optimal: bool,
    },
}

fn read(path: &Path) -> Result<String, String> {
    if path == Path::new("-") {
        return io::read_to_string(io::stdin()).map_err(|e| e.to_string());
    }
    fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn diagnostic(path: &Path, source: &str, error: Error) -> String {
    let mut message = format!("{}:{error}", path.display());
    if let Error::Source { line, column, .. } = error {
        if let Some(text) = source.lines().nth(line - 1) {
            message.push_str(&format!("\n  {text}\n  {}^", " ".repeat(column - 1)));
        }
    } else {
        message = format!("{}: {error}", path.display());
    }
    message
}

fn compile(file: &File, source: &str, limits: &Limits) -> Result<(Program, Stats), String> {
    compile_with(source, file.plan.as_deref(), limits)
        .map_err(|e| diagnostic(&file.file, source, e))
}

fn verify(
    json: &str,
    source: Option<&str>,
    plan: Option<&str>,
    optimal: bool,
    limits: &Limits,
) -> Result<Program, String> {
    let cert: Certificate =
        serde_json::from_str(json).map_err(|e| format!("invalid certificate JSON: {e}"))?;
    if plan.is_some_and(|name| name != cert.plan) {
        return Err(format!("certificate is for plan '{}'", cert.plan));
    }
    cert.verify(source, optimal, limits)
        .map_err(|e| e.to_string())
}

fn load(file: &File, limits: &Limits) -> Result<Program, String> {
    let text = read(&file.file)?;
    if text.trim_start().starts_with('{') {
        verify(&text, None, file.plan.as_deref(), false, limits)
    } else {
        compile(file, &text, limits).map(|(program, _)| program)
    }
}

fn counts(stats: &Stats) -> String {
    let mut parts = vec![format!(
        "{} world{}",
        stats.worlds,
        if stats.worlds == 1 { "" } else { "s" }
    )];
    if stats.tables > 1 {
        parts.push(format!(
            "{} of {} sender tables feasible",
            stats.feasible_tables, stats.tables
        ));
    }
    parts.push(format!(
        "{} state{}",
        stats.states,
        if stats.states == 1 { "" } else { "s" }
    ));
    parts.join(", ")
}

fn value(raw: &str) -> Result<Value, String> {
    let raw = raw.trim();
    serde_json::from_str(raw).or_else(|_| {
        if raw.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && raw.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            Ok(Value::Symbol(raw.to_owned()))
        } else {
            Err("expected a JSON value or an enum member".into())
        }
    })
}

fn inputs(world: Option<String>, pairs: Vec<String>) -> Result<BTreeMap<String, Value>, String> {
    let mut values = match world {
        None => BTreeMap::new(),
        Some(raw) => {
            let json = if let Some(path) = raw.strip_prefix('@') {
                read(Path::new(path))?
            } else if raw == "-" {
                read(Path::new("-"))?
            } else {
                raw
            };
            serde_json::from_str(&json)
                .map_err(|e| format!("expected a JSON object for --world: {e}"))?
        }
    };
    for pair in pairs {
        let (name, raw) = pair.split_once('=').ok_or("expected NAME=VALUE")?;
        if values.insert(name.into(), value(raw)?).is_some() {
            return Err(format!("duplicate input '{name}'"));
        }
    }
    Ok(values)
}

fn converse(program: &Program) -> Result<Transcript, String> {
    let mut session = program.session();
    while let Some(question) = session.question() {
        eprint!("ask {question}? ");
        let mut line = String::new();
        if io::stdin()
            .read_line(&mut line)
            .map_err(|e| e.to_string())?
            == 0
        {
            return Err("expected a reply on stdin".into());
        }
        session.reply(&value(&line)?).map_err(|e| e.to_string())?;
    }
    session.finish().map_err(|e| e.to_string())
}

fn execute(cli: Cli) -> Result<String, String> {
    let limits = Limits {
        max_worlds: cli.max_worlds,
        max_tables: cli.max_tables,
        max_states: cli.max_states,
        timeout: cli.timeout_ms.map(Duration::from_millis),
    };
    match cli.command {
        Command::Compile {
            source,
            output,
            json,
            stats,
        } => {
            let (program, search) = compile(&source, &read(&source.file)?, &limits)?;
            if stats {
                eprintln!("{}", counts(&search));
            }
            if !json && output.is_none() {
                return Ok(program.to_string());
            }
            let mut data =
                serde_json::to_string_pretty(program.certificate()).map_err(|e| e.to_string())?;
            data.push('\n');
            if let Some(path) = output
                && path != Path::new("-")
            {
                if path
                    .canonicalize()
                    .is_ok_and(|p| Some(p) == source.file.canonicalize().ok())
                {
                    return Err("refusing to overwrite the source with its certificate".into());
                }
                fs::write(&path, data).map_err(|e| format!("{}: {e}", path.display()))?;
                return Ok(String::new());
            }
            Ok(data)
        }
        Command::Check { source } => {
            let (program, stats) = compile(&source, &read(&source.file)?, &limits)?;
            let cert = program.certificate();
            Ok(format!(
                "{}: worst-case cost {}, {}\n",
                cert.plan,
                cert.cost,
                counts(&stats)
            ))
        }
        Command::Verify {
            file,
            source,
            plan,
            optimal,
        } => {
            let expected = source.as_deref().map(read).transpose()?;
            let program = verify(
                &read(&file)?,
                expected.as_deref(),
                plan.as_deref(),
                optimal,
                &limits,
            )?;
            let cert = program.certificate();
            let qualifier = if optimal { "optimal " } else { "" };
            Ok(format!(
                "verified {}: {} worlds, {qualifier}worst-case cost {}\n",
                cert.plan,
                cert.worlds.len(),
                cert.cost
            ))
        }
        Command::Send { file, sender, plan } => {
            if file == Path::new("-") {
                return Err("stdin is reserved for the sender's private inputs".into());
            }
            let program = load(&File { file, plan }, &limits)?;
            let inputs: Vec<Value> = serde_json::from_reader(io::stdin().lock())
                .map_err(|e| format!("expected a JSON array of private inputs: {e}"))?;
            let reply = program.send(&sender, &inputs).map_err(|e| e.to_string())?;
            serde_json::to_string(reply)
                .map(|s| s + "\n")
                .map_err(|e| e.to_string())
        }
        Command::Run {
            source,
            inputs: pairs,
            world,
            interactive,
            trace,
            json,
        } => {
            if source.file == Path::new("-") && (interactive || world.as_deref() == Some("-")) {
                return Err("stdin cannot provide both source and input".into());
            }
            let program = load(&source, &limits)?;
            let transcript = if interactive {
                converse(&program)?
            } else {
                program
                    .run(&inputs(world, pairs)?)
                    .map_err(|e| e.to_string())?
            };
            if json {
                return serde_json::to_string(&transcript)
                    .map(|data| data + "\n")
                    .map_err(|e| e.to_string());
            }
            if !trace {
                return Ok(format!("{}\n", transcript.result));
            }
            let mut output = String::new();
            for exchange in transcript.exchanges {
                output.push_str(&format!(
                    "ask {} -> {}\n",
                    exchange.question, exchange.reply
                ));
            }
            output.push_str(&format!(
                "return {}\ncost {}\n",
                transcript.result, transcript.cost
            ));
            Ok(output)
        }
    }
}

fn main() -> ExitCode {
    match execute(Cli::parse()) {
        Ok(output) => match io::stdout().write_all(output.as_bytes()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        },
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
