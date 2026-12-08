#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! sigmaos-service-wrapper — generate SysV/systemd service wrappers.

use sigmaos_service_wrapper as lib;
use std::io::Read;
use std::process::ExitCode;

fn usage() -> ! {
    eprintln!("usage: sigmaos-service-wrapper <cmd> [args]");
    eprintln!("  render <spec-file> [sysv|systemd]   render wrapper (default sysv)");
    eprintln!("  check <spec-file>                  validate spec");
    eprintln!("  install <spec-file> <dir>          render + write into dir");
    std::process::exit(2);
}

fn read_spec(path: &str) -> Result<String, String> {
    if path == "-" {
        let mut s = String::new();
        std::io::stdin()
            .read_to_string(&mut s)
            .map_err(|e| e.to_string())?;
        Ok(s)
    } else {
        std::fs::read_to_string(path).map_err(|e| e.to_string())
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        usage();
    }
    match args[1].as_str() {
        "check" if args.len() == 3 => match read_spec(&args[2]) {
            Ok(text) => match lib::parse_spec(&text) {
                Ok(s) => {
                    println!("ok: {} ({} args)", s.name, s.exec.len());
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("invalid: {e}");
                    ExitCode::FAILURE
                }
            },
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        "render" if args.len() >= 3 => {
            let format = args.get(3).map(String::as_str).unwrap_or("sysv");
            if !matches!(format, "sysv" | "systemd") {
                eprintln!("error: format must be sysv|systemd");
                return ExitCode::FAILURE;
            }
            match read_spec(&args[2]) {
                Ok(text) => match lib::parse_spec(&text) {
                    Ok(s) => {
                        print!(
                            "{}",
                            if format == "sysv" {
                                lib::render_sysv(&s)
                            } else {
                                lib::render_systemd(&s)
                            }
                        );
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("invalid: {e}");
                        ExitCode::FAILURE
                    }
                },
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "install" if args.len() >= 4 => match read_spec(&args[2]) {
            Ok(text) => match lib::parse_spec(&text) {
                Ok(s) => {
                    let dir = std::path::Path::new(&args[3]);
                    if let Err(e) = std::fs::create_dir_all(dir) {
                        eprintln!("error: {e}");
                        return ExitCode::FAILURE;
                    }
                    let (fname, content) = if args.len() > 4 && args[4] == "systemd" {
                        (format!("{}.service", s.name), lib::render_systemd(&s))
                    } else {
                        (s.name.clone(), lib::render_sysv(&s))
                    };
                    let path = dir.join(fname);
                    match std::fs::write(&path, content) {
                        Ok(()) => {
                            #[cfg(unix)]
                            {
                                use std::os::unix::fs::PermissionsExt;
                                let _ = std::fs::set_permissions(
                                    &path,
                                    std::fs::Permissions::from_mode(0o755),
                                );
                            }
                            println!("wrote {}", path.display());
                            ExitCode::SUCCESS
                        }
                        Err(e) => {
                            eprintln!("error: {e}");
                            ExitCode::FAILURE
                        }
                    }
                }
                Err(e) => {
                    eprintln!("invalid: {e}");
                    ExitCode::FAILURE
                }
            },
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        _ => usage(),
    }
}
