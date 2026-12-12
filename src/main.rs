use std::io::{self, IsTerminal};
use std::process::ExitCode;

use anyhow::Result;
use clap::Parser;

use git_unveil::cli::{Cli, ColorChoice, Command};
use git_unveil::diff::{run_diff, run_textconv};
use git_unveil::formats::default_registry;
use git_unveil::git::{run_doctor, run_install, run_uninstall, InstallScope};
use git_unveil::render::{render_report, OutputFormat, RenderOptions};

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("git-unveil: {err:#}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<ExitCode> {
    let cli = Cli::parse();
    let registry = default_registry();

    match cli.command {
        Command::Textconv(args) => {
            let limits = args.limits.to_limits();
            let opts = args.limits.to_diff_options();
            let stdout = io::stdout();
            let mut handle = stdout.lock();
            run_textconv(
                &registry,
                &args.file,
                &limits,
                &opts,
                args.strict,
                &mut handle,
            )?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Diff(args) => {
            let limits = args.limits.to_limits();
            let opts = args.limits.to_diff_options();
            let report = run_diff(&registry, &args.old, &args.new, &limits, &opts)?;
            let use_color = match args.color {
                ColorChoice::Always => true,
                ColorChoice::Never => false,
                ColorChoice::Auto => {
                    std::env::var_os("NO_COLOR").is_none() && io::stdout().is_terminal()
                }
            };
            let render_opts = RenderOptions {
                use_color,
                max_markdown_chars: args.max_markdown_chars,
            };
            let stdout = io::stdout();
            let mut handle = stdout.lock();
            render_report(
                &report,
                OutputFormat::from(args.format),
                &render_opts,
                &mut handle,
            )?;
            if args.exit_code && report.is_changed() {
                Ok(ExitCode::from(1))
            } else {
                Ok(ExitCode::SUCCESS)
            }
        }
        Command::Install(args) => {
            let scope = if args.global {
                InstallScope::Global
            } else if args.private {
                InstallScope::LocalPrivate
            } else {
                InstallScope::LocalRepo
            };
            let summary = run_install(&registry, scope, args.dry_run)?;
            println!("{summary}");
            Ok(ExitCode::SUCCESS)
        }
        Command::Uninstall(args) => {
            let scope = if args.global {
                InstallScope::Global
            } else if args.private {
                InstallScope::LocalPrivate
            } else {
                InstallScope::LocalRepo
            };
            let summary = run_uninstall(scope)?;
            println!("{summary}");
            Ok(ExitCode::SUCCESS)
        }
        Command::Doctor => {
            let report = run_doctor(&registry)?;
            println!("{report}");
            Ok(ExitCode::SUCCESS)
        }
        Command::Formats => {
            println!("Supported formats:");
            for fmt in registry.supported_formats() {
                let exts = fmt
                    .extensions()
                    .iter()
                    .map(|e| format!("*.{e}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                println!("  {fmt:<10} {exts}");
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}
