//! CLI utility (`apx-size`) for calculating APX node virtual-file byte sizes
//! (`.apx`, `.in`, `.out`, `.cin`, `.cout`).

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::process::ExitCode;

use apx::parser::NodeParser;
use apx::runtime::NodeInstance;

struct Report {
    file: String,
    node: String,
    apx_bytes: usize,
    in_bytes: usize,
    out_bytes: usize,
    cin_bytes: usize,
    cout_bytes: usize,
    require_ports: usize,
    provide_ports: usize,
}

fn unit(count: usize, singular: &str) -> String {
    if count == 1 {
        singular.to_owned()
    } else {
        format!("{singular}s")
    }
}

fn format_text(r: &Report) -> String {
    let val_width = [
        r.apx_bytes,
        r.in_bytes,
        r.out_bytes,
        r.cin_bytes,
        r.cout_bytes,
    ]
    .into_iter()
    .map(|v| v.to_string().len())
    .max()
    .unwrap_or(1);

    let row = |label: &str, value: usize, note: &str| -> String {
        let u = unit(value, "byte");
        if note.is_empty() {
            format!("  {label:<18}  {value:>val_width$} {u}")
        } else {
            format!("  {label:<18}  {value:>val_width$} {u} {note}")
        }
    };

    let req_note = format!("({} {})", r.require_ports, unit(r.require_ports, "port"));
    let prov_note = format!("({} {})", r.provide_ports, unit(r.provide_ports, "port"));

    [
        r.file.clone(),
        String::new(),
        "Definition".to_owned(),
        row("Uncompressed(.apx):", r.apx_bytes, ""),
        String::new(),
        "Data".to_owned(),
        row("Input(.in):", r.in_bytes, ""),
        row("Output(.out):", r.out_bytes, ""),
        String::new(),
        "Port count".to_owned(),
        row("Input(.cin):", r.cin_bytes, &req_note),
        row("Output(.cout):", r.cout_bytes, &prov_note),
    ]
    .join("\n")
}

fn format_json(r: &Report) -> String {
    let file_esc = apx::writer::format_json_string(&r.file);
    let node_esc = apx::writer::format_json_string(&r.node);
    format!(
        "{{\n  \"file\": {file_esc},\n  \"node\": {node_esc},\n  \"apx\": {},\n  \"in\": {},\n  \"out\": {},\n  \"cin\": {},\n  \"cout\": {},\n  \"require_ports\": {},\n  \"provide_ports\": {}\n}}",
        r.apx_bytes,
        r.in_bytes,
        r.out_bytes,
        r.cin_bytes,
        r.cout_bytes,
        r.require_ports,
        r.provide_ports
    )
}

fn print_usage() {
    eprintln!("Usage: apx-size [--json] [FILE ...]");
    eprintln!(
        "Calculate serialized virtual-file sizes (.apx, .in, .out, .cin, .cout) of APX nodes."
    );
    eprintln!("Reads from stdin when no FILE is given or FILE is '-'.");
}

fn compute_report(display_name: Option<String>, text: &str) -> Result<Report, String> {
    let node = NodeParser::new()
        .parse_str(text)
        .map_err(|e| format!("parse error: {e}"))?;
    let inst = NodeInstance::new(node).map_err(|e| format!("compile error: {e}"))?;
    let nd = inst.node_data();
    Ok(Report {
        file: display_name.unwrap_or_else(|| format!("{}.apx", inst.name())),
        node: inst.name().to_owned(),
        apx_bytes: text.len(),
        in_bytes: nd.in_size(),
        out_bytes: nd.out_size(),
        cin_bytes: nd.cin_size(),
        cout_bytes: nd.cout_size(),
        require_ports: inst.require_ports().len(),
        provide_ports: inst.provide_ports().len(),
    })
}

fn run() -> Result<(), String> {
    let mut json = false;
    let mut files = Vec::new();

    for arg in env::args().skip(1) {
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                return Ok(());
            }
            "--json" => json = true,
            other if other.starts_with('-') && other != "-" => {
                return Err(format!("unknown option '{other}'"));
            }
            path => files.push(path.to_owned()),
        }
    }

    if files.is_empty() {
        files.push("-".to_owned());
    }

    let mut reports = Vec::with_capacity(files.len());
    let mut stdin_used = false;

    for path in files {
        let (display_name, text) = if path == "-" {
            if stdin_used {
                return Err("standard input ('-') can only be specified once".into());
            }
            stdin_used = true;
            let mut buf = String::new();
            io::stdin()
                .read_to_string(&mut buf)
                .map_err(|e| format!("failed to read stdin: {e}"))?;
            (None, buf)
        } else {
            let text =
                fs::read_to_string(&path).map_err(|e| format!("failed to read '{path}': {e}"))?;
            let name = Path::new(&path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&path)
                .to_owned();
            (Some(name), text)
        };
        reports.push(compute_report(display_name, &text)?);
    }

    if json {
        if reports.len() == 1 {
            println!("{}", format_json(&reports[0]));
        } else {
            let joined: Vec<String> = reports.iter().map(format_json).collect();
            println!("[\n{}\n]", joined.join(",\n"));
        }
    } else {
        let blocks: Vec<String> = reports.iter().map(format_text).collect();
        println!("{}", blocks.join("\n\n---\n\n"));
    }

    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("apx-size: {msg}");
            ExitCode::FAILURE
        }
    }
}
