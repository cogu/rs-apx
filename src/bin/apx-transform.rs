//! CLI utility (`apx-transform`) for offline APX IDL v1.3 transformations
//! (`normalize`, `compact`, `mirror`).

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::mem;
use std::process::ExitCode;

use apx::PortType;
use apx::model::Node;
use apx::parser::NodeParser;
use apx::writer::Writer;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn print_top_usage() {
    eprintln!("Usage: apx-transform <action> [OPTIONS] [FILE]");
    eprintln!();
    eprintln!("Actions:");
    eprintln!("  normalize   Sort declarations and emit named type references (T[\"Name\"])");
    eprintln!("  compact     Emit compact numeric type references (T[0])");
    eprintln!("  mirror      Invert provide (P) and require (R) ports");
    eprintln!();
    eprintln!("Options:");
    eprintln!("  -h, --help      Show help for apx-transform or a specific action");
    eprintln!("  --version       Show version information");
}

fn print_action_usage(action: &str) {
    match action {
        "normalize" => {
            eprintln!("Usage: apx-transform normalize [OPTIONS] [FILE]");
            eprintln!("Sort declarations and rewrite type references in named form (T[\"Name\"]).");
            eprintln!();
            eprintln!("Options:");
            eprintln!(
                "  -o, --output <PATH>   Output file path ('-' for stdout; defaults to stdout for stdin or overwriting FILE)"
            );
            eprintln!(
                "  --mirror              Invert provide and require ports in the output node"
            );
            eprintln!("  -h, --help            Show this help message");
        }
        "compact" => {
            eprintln!("Usage: apx-transform compact [OPTIONS] [FILE]");
            eprintln!("Rewrite an APX file with compact numeric type references (T[0]).");
            eprintln!();
            eprintln!("Options:");
            eprintln!(
                "  -o, --output <PATH>   Output file path ('-' for stdout; defaults to stdout for stdin or overwriting FILE)"
            );
            eprintln!(
                "  --sort / --no-sort    Sort data types and ports alphabetically (default: --sort)"
            );
            eprintln!(
                "  --mirror              Invert provide and require ports in the output node"
            );
            eprintln!("  -h, --help            Show this help message");
        }
        "mirror" => {
            eprintln!("Usage: apx-transform mirror [OPTIONS] [FILE]");
            eprintln!("Invert provide (P) and require (R) ports on an APX node.");
            eprintln!();
            eprintln!("Options:");
            eprintln!("  -n, --name <NAME>     Optional new name for the mirrored APX node");
            eprintln!(
                "  -o, --output <PATH>   Output file path ('-' for stdout; defaults to stdout for stdin or overwriting FILE)"
            );
            eprintln!(
                "  --sort / --no-sort    Sort data types and ports alphabetically (default: --sort)"
            );
            eprintln!("  --compact             Emit compact numeric type references (T[0])");
            eprintln!("  -h, --help            Show this help message");
        }
        _ => print_top_usage(),
    }
}

fn mirror_in_place(node: &mut Node, new_name: Option<String>) {
    if let Some(name) = new_name {
        node.name = name;
    }
    mem::swap(&mut node.provide_ports, &mut node.require_ports);
    for port in &mut node.provide_ports {
        port.port_type = PortType::Provide;
    }
    for port in &mut node.require_ports {
        port.port_type = PortType::Require;
    }
}

fn read_input(input_file: &str) -> Result<String, String> {
    if input_file == "-" {
        let mut buf = String::new();
        io::stdin()
            .read_to_string(&mut buf)
            .map_err(|e| format!("failed to read stdin: {e}"))?;
        Ok(buf)
    } else {
        fs::read_to_string(input_file).map_err(|e| format!("failed to read '{input_file}': {e}"))
    }
}

fn write_output(text: &str, input_file: &str, output_file: Option<&str>) -> Result<(), String> {
    if output_file == Some("-") || (output_file.is_none() && input_file == "-") {
        io::stdout()
            .write_all(text.as_bytes())
            .map_err(|e| format!("failed to write stdout: {e}"))?;
    } else {
        let dest = output_file.unwrap_or(input_file);
        fs::write(dest, text.as_bytes()).map_err(|e| format!("failed to write '{dest}': {e}"))?;
    }
    Ok(())
}

struct CommonOptions {
    input_file: String,
    output_file: Option<String>,
    sort: bool,
    mirror: bool,
    compact: bool,
    name: Option<String>,
    show_help: bool,
}

fn parse_action_args(
    action: &str,
    mut args: impl Iterator<Item = String>,
) -> Result<CommonOptions, String> {
    let mut opts = CommonOptions {
        input_file: "-".to_owned(),
        output_file: None,
        sort: true,
        mirror: action == "mirror",
        compact: action == "compact",
        name: None,
        show_help: false,
    };
    let mut input_seen = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                opts.show_help = true;
                return Ok(opts);
            }
            "-o" | "--output" => {
                let path = args
                    .next()
                    .ok_or_else(|| format!("missing argument after '{arg}'"))?;
                opts.output_file = Some(path);
            }
            "--sort" if action == "compact" || action == "mirror" => opts.sort = true,
            "--no-sort" if action == "compact" || action == "mirror" => opts.sort = false,
            "--mirror" if action == "normalize" || action == "compact" => opts.mirror = true,
            "--compact" if action == "mirror" => opts.compact = true,
            "-n" | "--name" if action == "mirror" => {
                let name = args
                    .next()
                    .ok_or_else(|| format!("missing argument after '{arg}'"))?;
                opts.name = Some(name);
            }
            other if other.starts_with('-') && other != "-" => {
                return Err(format!("unknown option '{other}' for action '{action}'"));
            }
            path => {
                if input_seen {
                    return Err("only one input file may be specified".into());
                }
                input_seen = true;
                opts.input_file = path.to_owned();
            }
        }
    }

    Ok(opts)
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let Some(first) = args.next() else {
        print_top_usage();
        return Err("missing required <action>".into());
    };

    match first.as_str() {
        "-h" | "--help" => {
            print_top_usage();
            Ok(())
        }
        "--version" => {
            println!("apx-transform {VERSION}");
            Ok(())
        }
        action @ ("normalize" | "compact" | "mirror") => {
            let opts = parse_action_args(action, args)?;
            if opts.show_help {
                print_action_usage(action);
                return Ok(());
            }
            let text = read_input(&opts.input_file)?;
            let mut node = NodeParser::new()
                .parse_str_with_sort(&text, opts.sort)
                .map_err(|e| format!("parse error: {e}"))?;
            if opts.mirror {
                mirror_in_place(&mut node, opts.name);
            }
            let formatted = Writer::new()
                .with_compact(opts.compact)
                .write_str(&node)
                .map_err(|e| format!("format error: {e}"))?;
            write_output(&formatted, &opts.input_file, opts.output_file.as_deref())?;
            Ok(())
        }
        other => Err(format!(
            "unknown action '{other}' (expected 'normalize', 'compact', or 'mirror')"
        )),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("apx-transform: error: {msg}");
            ExitCode::FAILURE
        }
    }
}
