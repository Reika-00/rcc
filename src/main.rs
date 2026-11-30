mod ast;
mod codegen;
mod error;
mod lexer;
mod parser;
mod preprocess;
mod types;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use codegen::CodeGen;
use error::{Error, Result};
use parser::Parser;
use preprocess::Preprocessor;

fn main() {
    if let Err(e) = run() {
        eprintln!("{}", e);
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let mut args = env::args().skip(1).peekable();
    let mut input: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut include_paths: Vec<PathBuf> = Vec::new();
    let mut emit_asm = false;
    let mut compile_only = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_help();
                return Ok(());
            }
            "-v" | "--version" => {
                println!("rcc 0.1.0 - a small C compiler written in Rust");
                return Ok(());
            }
            "-S" => emit_asm = true,
            "-c" => compile_only = true,
            "-o" => {
                let v = args
                    .next()
                    .ok_or_else(|| Error::plain("-o requires an argument"))?;
                output = Some(PathBuf::from(v));
            }
            "-I" => {
                let v = args
                    .next()
                    .ok_or_else(|| Error::plain("-I requires an argument"))?;
                include_paths.push(PathBuf::from(v));
            }
            "-O0" | "-O1" | "-O2" | "-O3" | "-Os" | "-g" | "-Wall" | "-Wextra"
            | "-pedantic" | "-std=c89" | "-std=c99" | "-std=c11" | "-std=c17"
            | "-std=gnu89" | "-std=gnu99" | "-std=gnu11" | "-fno-pie" | "-no-pie" => {}
            _ if arg.starts_with("-I") && arg.len() > 2 => {
                include_paths.push(PathBuf::from(&arg[2..]));
            }
            _ if arg.starts_with('-') && arg.len() > 1 => {
                return Err(Error::plain(format!("unknown option '{}'", arg)));
            }
            _ => {
                if input.is_some() {
                    return Err(Error::plain("only one input file is supported"));
                }
                input = Some(PathBuf::from(arg));
            }
        }
    }

    let input = input.ok_or_else(|| Error::plain("no input file (try --help)"))?;
    if !input.exists() {
        return Err(Error::plain(format!("cannot open '{}'", input.display())));
    }

    let mut pp = Preprocessor::new(include_paths);
    let toks = pp.run_file(&input)?;
    let prog = Parser::parse(toks)?;
    let asm = CodeGen::generate(&prog)?;

    if emit_asm {
        let out = output.unwrap_or_else(|| input.with_extension("s"));
        fs::write(&out, asm)
            .map_err(|e| Error::plain(format!("cannot write '{}': {}", out.display(), e)))?;
        return Ok(());
    }

    let tmp = temp_asm_path();
    fs::write(&tmp, asm)
        .map_err(|e| Error::plain(format!("cannot write temporary file: {}", e)))?;

    let out = output.unwrap_or_else(|| {
        if compile_only {
            input.with_extension("o")
        } else {
            PathBuf::from("a.out")
        }
    });

    let status = if compile_only {
        Command::new("cc")
            .arg("-c")
            .arg("-o")
            .arg(&out)
            .arg(&tmp)
            .status()
    } else {
        Command::new("cc")
            .arg("-no-pie")
            .arg("-o")
            .arg(&out)
            .arg(&tmp)
            .status()
    };

    let _ = fs::remove_file(&tmp);
    let status = status.map_err(|e| Error::plain(format!("failed to run 'cc': {}", e)))?;
    if !status.success() {
        return Err(Error::plain("assembler/linker failed"));
    }
    Ok(())
}

fn temp_asm_path() -> PathBuf {
    let pid = std::process::id();
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    PathBuf::from(format!("/tmp/rcc-{}-{}.s", pid, n))
}

fn print_help() {
    println!(
        "rcc - a small C compiler (x86-64 System V, written in Rust)\n\
\n\
Usage: rcc [options] file.c\n\
\n\
Options:\n\
  -o <file>     output file (a.out by default)\n\
  -S            emit assembly only\n\
  -c            compile and assemble, do not link\n\
  -I <dir>      add include search directory\n\
  -h, --help    show this help\n\
  -v, --version show version\n\
\n\
The compiler supports a practical subset of C: integer and pointer types,\n\
arrays, structs/unions/enums, typedefs, functions, variadic calls, most\n\
statements and operators. Floating point, bit-fields and struct-by-value\n\
parameters are not supported."
    );
}

#[allow(dead_code)]
fn _p(_: &Path) {}
