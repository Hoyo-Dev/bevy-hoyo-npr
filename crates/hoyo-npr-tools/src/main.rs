use std::fs::File;
use std::path::PathBuf;

use clap::{Parser, Subcommand};
use serde::Serialize;

#[derive(Debug, Parser)]
#[command(
    name = "hoyo-npr-tools",
    version,
    about = "Offline asset tooling for bevy_hoyo_npr"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Print tool metadata as JSON (placeholder for FND-01).
    Info,
    /// Read PNG dimensions and report them as JSON (placeholder for FND-01).
    InspectPng {
        /// Path to the PNG file to inspect.
        path: PathBuf,
    },
}

#[derive(Debug, Serialize)]
struct ToolInfo<'a> {
    name: &'a str,
    version: &'a str,
    placeholder: bool,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    match cli.command.unwrap_or(Command::Info) {
        Command::Info => {
            let info = ToolInfo {
                name: env!("CARGO_PKG_NAME"),
                version: env!("CARGO_PKG_VERSION"),
                placeholder: true,
            };
            println!("{}", serde_json::to_string_pretty(&info)?);
        }
        Command::InspectPng { path } => {
            let file = File::open(&path)?;
            let decoder = png::Decoder::new(std::io::BufReader::new(file));
            let reader = decoder.read_info()?;
            let info = reader.info();
            let output = serde_json::json!({
                "path": path.display().to_string(),
                "width": info.width,
                "height": info.height,
            });
            println!("{}", serde_json::to_string_pretty(&output)?);
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_is_default_subcommand() {
        let cli = Cli::try_parse_from(["hoyo-npr-tools"]).expect("CLI should parse");
        assert!(matches!(
            cli.command.unwrap_or(Command::Info),
            Command::Info
        ));
    }

    #[test]
    fn info_json_contains_package_metadata() {
        let info = ToolInfo {
            name: env!("CARGO_PKG_NAME"),
            version: env!("CARGO_PKG_VERSION"),
            placeholder: true,
        };
        let json = serde_json::to_value(info).expect("tool info should serialize");
        assert_eq!(json["name"], "hoyo-npr-tools");
        assert_eq!(json["version"], "0.1.0");
        assert_eq!(json["placeholder"], true);
    }

    #[test]
    fn inspect_png_subcommand_parses_path() {
        let cli = Cli::try_parse_from(["hoyo-npr-tools", "inspect-png", "sample.png"])
            .expect("subcommand should parse");
        match cli.command {
            Some(Command::InspectPng { path }) => {
                assert_eq!(path, PathBuf::from("sample.png"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }
}
