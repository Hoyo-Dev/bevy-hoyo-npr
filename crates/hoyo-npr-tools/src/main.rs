use std::fs::File;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use serde::Serialize;

use hoyo_npr_tools::sdf::{SdfBuildOptions, build_sdf};
use hoyo_npr_tools::texture::{AssetDiagnostic, check_texture_manifest, pack_texture};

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
    /// Print tool metadata as JSON.
    Info,
    /// Read PNG dimensions and report them as JSON.
    InspectPng {
        /// Path to the PNG file to inspect.
        path: PathBuf,
    },
    /// Build a 16-bit single-channel grayscale facial SDF threshold map from
    /// angle-ordered one-sided shadow mask PNGs.
    SdfBuild {
        /// Directory containing angle_<deg>.png or angle_<index>.png masks.
        #[arg(long)]
        inputs: PathBuf,
        /// Number of angle samples to use (default 9).
        #[arg(long, default_value_t = 9)]
        count: usize,
        /// Output 16-bit grayscale PNG path.
        #[arg(long)]
        out: PathBuf,
        /// Optional Gaussian blur sigma applied to normalized thresholds.
        #[arg(long)]
        blur: Option<f64>,
    },
    /// Validate manifest textures, `.meta` sidecars and SHA-256 against
    /// docs/asset_spec.md and emit a JSON diagnostic array.
    TextureCheck {
        /// Path to the schema-v1 manifest JSON file.
        #[arg(long)]
        manifest: PathBuf,
        /// Asset root used to resolve manifest-relative texture paths
        /// (defaults to the manifest's parent directory).
        #[arg(long)]
        asset_root: Option<PathBuf>,
    },
    /// Pack up to four source PNGs or constants into a deterministic lossless
    /// RGBA8 linear PNG according to a JSON spec.
    TexturePack {
        /// Path to the pack spec JSON file, or an inline JSON object string.
        #[arg(long)]
        spec: String,
        /// Output RGBA8 PNG path.
        #[arg(long)]
        out: PathBuf,
    },
}

#[derive(Debug, Serialize)]
struct ToolInfo<'a> {
    name: &'a str,
    version: &'a str,
    placeholder: bool,
}

fn run(cli: Cli) -> Result<ExitCode, Box<dyn std::error::Error>> {
    match cli.command.unwrap_or(Command::Info) {
        Command::Info => {
            let info = ToolInfo {
                name: env!("CARGO_PKG_NAME"),
                version: env!("CARGO_PKG_VERSION"),
                placeholder: true,
            };
            println!("{}", serde_json::to_string_pretty(&info)?);
            Ok(ExitCode::SUCCESS)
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
            Ok(ExitCode::SUCCESS)
        }
        Command::SdfBuild {
            inputs,
            count,
            out,
            blur,
        } => {
            build_sdf(&SdfBuildOptions {
                inputs,
                count,
                out,
                blur_sigma: blur,
            })?;
            Ok(ExitCode::SUCCESS)
        }
        Command::TextureCheck {
            manifest,
            asset_root,
        } => {
            let diagnostics = check_texture_manifest(&manifest, asset_root.as_deref());
            println!("{}", serde_json::to_string_pretty(&diagnostics)?);
            Ok(ExitCode::from(diagnostics_exit_code(&diagnostics)))
        }
        Command::TexturePack { spec, out } => {
            pack_texture(&spec, &out)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn diagnostics_exit_code(diagnostics: &[AssetDiagnostic]) -> u8 {
    if diagnostics.is_empty() { 0 } else { 1 }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(1)
        }
    }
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

    #[test]
    fn new_subcommands_parse_expected_arguments() {
        let cli = Cli::try_parse_from([
            "hoyo-npr-tools",
            "sdf-build",
            "--inputs",
            "masks",
            "--count",
            "9",
            "--out",
            "face_sdf.png",
            "--blur",
            "1.5",
        ])
        .expect("sdf-build should parse");
        match cli.command {
            Some(Command::SdfBuild {
                inputs,
                count,
                out,
                blur,
            }) => {
                assert_eq!(inputs, PathBuf::from("masks"));
                assert_eq!(count, 9);
                assert_eq!(out, PathBuf::from("face_sdf.png"));
                assert_eq!(blur, Some(1.5));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let cli = Cli::try_parse_from([
            "hoyo-npr-tools",
            "texture-check",
            "--manifest",
            "manifest.json",
            "--asset-root",
            "assets",
        ])
        .expect("texture-check should parse");
        match cli.command {
            Some(Command::TextureCheck {
                manifest,
                asset_root,
            }) => {
                assert_eq!(manifest, PathBuf::from("manifest.json"));
                assert_eq!(asset_root, Some(PathBuf::from("assets")));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let cli = Cli::try_parse_from([
            "hoyo-npr-tools",
            "texture-pack",
            "--spec",
            "pack.json",
            "--out",
            "packed.png",
        ])
        .expect("texture-pack should parse");
        match cli.command {
            Some(Command::TexturePack { spec, out }) => {
                assert_eq!(spec, "pack.json");
                assert_eq!(out, PathBuf::from("packed.png"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn texture_check_exit_code_is_zero_only_for_empty_diagnostics() {
        use hoyo_npr_tools::texture::{AssetDiagnosticCode, TextureSlot};

        assert_eq!(diagnostics_exit_code(&[]), 0);
        let diagnostics = vec![AssetDiagnostic {
            code: AssetDiagnosticCode::MissingSlot,
            asset: "textures/base_color.png".to_owned(),
            slot: Some(TextureSlot::BaseColor),
            material: Some("genshin_body".to_owned()),
            message: "missing".to_owned(),
        }];
        assert_eq!(diagnostics_exit_code(&diagnostics), 1);
        assert_ne!(diagnostics_exit_code(&diagnostics), 0);
    }
}
